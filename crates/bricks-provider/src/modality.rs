//! Modalities, capabilities and pre-send validation.
//!
//! A model *declares* what it accepts and produces; an adapter knows what its
//! protocol can *transport*. The effective capability is the intersection. A
//! request that needs anything outside it is refused with an explicit error
//! before it is sent — an attachment is never dropped or converted silently.
//!
//! Declaring more than an adapter can carry is allowed (the declaration may
//! describe the model while a future adapter or a specialised endpoint carries
//! the media), but it does not make the capability operational: see
//! [`protocol_support`] and the matrix in `docs/providers.md`.

use crate::config::{ModelConfig, Protocol};
use bricks_types::{
    ContentBlock, FileData, FilePart, Message, MessageContent, Modality, Role, ToolResultContent,
};
use std::collections::BTreeSet;

/// What an adapter can put on the wire for one protocol.
#[derive(Debug, Clone, Copy)]
pub struct ProtocolSupport {
    /// Input modalities the adapter can encode in a user message.
    pub inputs: &'static [Modality],
    /// Output modalities the adapter can decode from a response.
    pub outputs: &'static [Modality],
    /// Media (beyond text) the adapter can place inside a tool result.
    pub tool_result_media: &'static [Modality],
}

/// The transportable surface of each protocol adapter.
pub fn protocol_support(protocol: Protocol) -> ProtocolSupport {
    use Modality::*;
    match protocol {
        Protocol::ChatCompletions => ProtocolSupport {
            inputs: &[Text, Image, Audio, Video, Document],
            outputs: &[Text],
            tool_result_media: &[],
        },
        Protocol::Responses => ProtocolSupport {
            inputs: &[Text, Image, Document],
            outputs: &[Text],
            tool_result_media: &[],
        },
        Protocol::AnthropicMessages => ProtocolSupport {
            inputs: &[Text, Image, Document],
            outputs: &[Text],
            tool_result_media: &[Image, Document],
        },
    }
}

/// How a media payload is carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    /// Inline base64 data.
    Data,
    /// A remote URL the server fetches.
    Url,
    /// A file previously uploaded to the provider.
    FileId,
}

impl std::fmt::Display for SourceKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            SourceKind::Data => "inline data",
            SourceKind::Url => "URL",
            SourceKind::FileId => "file id",
        })
    }
}

/// Whether `protocol` can carry `modality` as `kind`.
pub fn supports_source(protocol: Protocol, modality: Modality, kind: SourceKind) -> bool {
    use Modality::*;
    use SourceKind::*;
    matches!(
        (protocol, modality, kind),
        (_, Text, _)
            | (Protocol::ChatCompletions, Image | Video, Data | Url)
            | (Protocol::ChatCompletions, Audio, Data)
            | (Protocol::ChatCompletions, Document, Data | FileId)
            | (Protocol::Responses, Image | Document, _)
            | (Protocol::AnthropicMessages, Image | Document, _)
    )
}

/// Declared and effective capabilities of a model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capabilities {
    pub input: BTreeSet<Modality>,
    pub output: BTreeSet<Modality>,
    pub document_mime_types: Vec<String>,
    pub streaming: bool,
}

impl Capabilities {
    /// What the configuration declares.
    pub fn declared(model: &ModelConfig) -> Self {
        Capabilities {
            input: model.input_modalities.iter().copied().collect(),
            output: model.output_modalities.iter().copied().collect(),
            document_mime_types: model.document_mime_types.clone(),
            streaming: model.streaming,
        }
    }

    /// Declared ∩ transportable by `protocol`'s adapter.
    pub fn effective(&self, protocol: Protocol) -> Self {
        let sup = protocol_support(protocol);
        let keep = |set: &BTreeSet<Modality>, allowed: &[Modality]| {
            set.iter()
                .copied()
                .filter(|m| allowed.contains(m))
                .collect()
        };
        Capabilities {
            input: keep(&self.input, sup.inputs),
            output: keep(&self.output, sup.outputs),
            document_mime_types: self.document_mime_types.clone(),
            streaming: self.streaming,
        }
    }

    /// Declared modalities no adapter of this protocol can carry yet.
    pub fn declared_but_not_transportable(
        &self,
        protocol: Protocol,
    ) -> (Vec<Modality>, Vec<Modality>) {
        let eff = self.effective(protocol);
        (
            self.input.difference(&eff.input).copied().collect(),
            self.output.difference(&eff.output).copied().collect(),
        )
    }
}

/// Map a canonical [`FileData`] variant to its transport [`SourceKind`].
pub(crate) fn source_kind(data: &FileData) -> SourceKind {
    match data {
        FileData::Data(_) => SourceKind::Data,
        FileData::Url(_) => SourceKind::Url,
        FileData::Reference(_) => SourceKind::FileId,
    }
}

pub(crate) fn source_fields(block: &ContentBlock) -> Option<(Modality, &FilePart)> {
    match block {
        ContentBlock::Image { source } => Some((Modality::Image, source)),
        ContentBlock::Audio { source } => Some((Modality::Audio, source)),
        ContentBlock::Video { source } => Some((Modality::Video, source)),
        ContentBlock::Document { source, .. } => Some((Modality::Document, source)),
        _ => None,
    }
}

fn mime_allowed(allowed: &[String], mime: &str) -> bool {
    allowed.iter().any(|a| {
        a == "*/*"
            || a.eq_ignore_ascii_case(mime)
            || a.strip_suffix("/*").is_some_and(|prefix| {
                mime.to_ascii_lowercase()
                    .starts_with(&format!("{}/", prefix.to_ascii_lowercase()))
            })
    })
}

fn check_media_block(
    block: &ContentBlock,
    caps: &Capabilities,
    protocol: Protocol,
    place: &str,
) -> Result<(), String> {
    let Some((modality, src)) = source_fields(block) else {
        return Ok(());
    };
    if !caps.input.contains(&modality) {
        let declared = caps
            .input
            .iter()
            .map(|m| m.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!(
            "{place}: a {modality} block cannot be sent: this model's declared input modalities \
             are [{declared}]"
        ));
    }
    if !protocol_support(protocol).inputs.contains(&modality) {
        return Err(format!(
            "{place}: a {modality} block cannot be sent: {modality} input is declared, but the \
             `{protocol}` adapter cannot transport it"
        ));
    }
    let kind = source_kind(&src.data);
    if !supports_source(protocol, modality, kind) {
        return Err(format!(
            "{place}: the `{protocol}` protocol cannot carry {modality} as {kind}"
        ));
    }
    if modality == Modality::Document {
        match src.media_type.as_deref() {
            Some(mime) => {
                if !mime_allowed(&caps.document_mime_types, mime) {
                    return Err(format!(
                        "{place}: document type `{mime}` is not in this model's document_mime_types ({})",
                        caps.document_mime_types.join(", ")
                    ));
                }
            }
            None => {
                if !mime_allowed(&caps.document_mime_types, "*/*") {
                    return Err(format!(
                        "{place}: the document has no media_type, so it cannot be checked against \
                         document_mime_types; set media_type (or declare \"*/*\")"
                    ));
                }
            }
        }
    }
    if matches!(modality, Modality::Audio | Modality::Video)
        && kind == SourceKind::Data
        && src.media_type.is_none()
    {
        return Err(format!(
            "{place}: inline {modality} needs a media_type (for example {})",
            if modality == Modality::Audio {
                "audio/wav"
            } else {
                "video/mp4"
            }
        ));
    }
    Ok(())
}

/// Refuse mid-conversation `Role::System` messages when the request disallows
/// them. System messages inside `messages` are never hoisted into `instructions`.
pub fn validate_request_system_role(req: &crate::CompletionRequest) -> bricks_types::Result<()> {
    if req.allow_system_in_messages {
        return Ok(());
    }
    if let Some((idx, _)) = req
        .messages
        .iter()
        .enumerate()
        .find(|(_, m)| m.role == Role::System)
    {
        return Err(bricks_types::BricksError::Unsupported(format!(
            "message {idx} (system): role `system` is not allowed inside `messages` when \
             allow_system_in_messages is false; pass top-level instructions instead"
        )));
    }
    Ok(())
}

/// Refuse, before sending, anything the model or adapter cannot carry.
pub fn validate_messages(
    messages: &[Message],
    requested_outputs: &[Modality],
    caps: &Capabilities,
    protocol: Protocol,
) -> Result<(), String> {
    let eff = caps.effective(protocol);
    for m in requested_outputs {
        if !eff.output.contains(m) {
            let (_, undeliverable) = caps.declared_but_not_transportable(protocol);
            let why = if undeliverable.contains(m) {
                format!("declared, but the `{protocol}` adapter cannot transport {m} output")
            } else {
                "not declared by this model".to_string()
            };
            return Err(format!("{m} output was requested: {why}"));
        }
    }

    let sup = protocol_support(protocol);
    for (i, msg) in messages.iter().enumerate() {
        let place = format!(
            "message {i} ({})",
            match msg.role {
                Role::User => "user",
                Role::Assistant => "assistant",
                Role::System => "system",
            }
        );
        let MessageContent::Blocks(blocks) = &msg.content else {
            continue;
        };
        for block in blocks {
            match (msg.role, block) {
                (Role::Assistant, b)
                    if source_fields(b).is_some() && b.modality() != Some(Modality::Text) =>
                {
                    return Err(format!(
                        "{place}: model-native media output in history cannot be re-sent \
                         (no adapter transports it); remove the {} block",
                        b.modality().map(|m| m.as_str()).unwrap_or("media")
                    ));
                }
                (_, ContentBlock::ToolResult { content, .. }) => {
                    if let ToolResultContent::Blocks(inner) = content {
                        for b in inner {
                            match b.modality() {
                                None | Some(Modality::Text) => {}
                                Some(m) => {
                                    // A tool-produced image/document is distinct from
                                    // model-native output; it is carried only where the
                                    // protocol has a tool-result media form.
                                    if !sup.tool_result_media.contains(&m) {
                                        return Err(format!(
                                            "{place}: a tool result contains a {m} block, which the \
                                             `{protocol}` protocol cannot carry inside a tool result"
                                        ));
                                    }
                                    if !caps.input.contains(&m) {
                                        return Err(format!(
                                            "{place}: a tool result contains a {m} block, but this \
                                             model does not accept {m} input"
                                        ));
                                    }
                                    check_media_block(
                                        b,
                                        caps,
                                        protocol,
                                        &format!("{place}, tool result"),
                                    )?;
                                }
                            }
                        }
                    }
                }
                (_, b) => check_media_block(b, caps, protocol, &place)?,
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bricks_types::Message;

    fn caps(input: &[Modality], output: &[Modality], mimes: &[&str]) -> Capabilities {
        Capabilities {
            input: input.iter().copied().collect(),
            output: output.iter().copied().collect(),
            document_mime_types: mimes.iter().map(|s| s.to_string()).collect(),
            streaming: true,
        }
    }

    fn user(blocks: Vec<ContentBlock>) -> Vec<Message> {
        vec![Message::user_blocks(blocks)]
    }

    use Modality::*;

    #[test]
    fn effective_is_declared_intersect_transportable() {
        let c = caps(
            &[Text, Image, Audio, Video, Document],
            &[Text, Image, Audio, Video, Document],
            &["application/pdf"],
        );
        let eff = c.effective(Protocol::ChatCompletions);
        assert_eq!(
            eff.input,
            BTreeSet::from([Text, Image, Audio, Video, Document])
        );
        assert_eq!(eff.output, BTreeSet::from([Text]));
        let eff = c.effective(Protocol::Responses);
        assert_eq!(eff.input, BTreeSet::from([Text, Image, Document]));
        let eff = c.effective(Protocol::AnthropicMessages);
        assert_eq!(eff.input, BTreeSet::from([Text, Image, Document]));
        let (inputs, outputs) = c.declared_but_not_transportable(Protocol::AnthropicMessages);
        assert_eq!(inputs, vec![Audio, Video]);
        assert_eq!(outputs, vec![Image, Audio, Video, Document]);
    }

    #[test]
    fn undeclared_media_is_refused_with_an_explicit_error() {
        let c = caps(&[Text], &[Text], &[]);
        let msgs = user(vec![ContentBlock::image_url("https://x/y.png")]);
        let err = validate_messages(&msgs, &[], &c, Protocol::ChatCompletions).unwrap_err();
        assert!(
            err.contains("image block cannot be sent") && err.contains("[text]"),
            "{err}"
        );
    }

    #[test]
    fn declared_but_untransportable_media_is_refused() {
        let c = caps(&[Text, Video, Audio], &[Text], &[]);
        let video = user(vec![ContentBlock::video_url("https://x/v.mp4")]);
        assert!(validate_messages(&video, &[], &c, Protocol::ChatCompletions).is_ok());
        for p in [Protocol::Responses, Protocol::AnthropicMessages] {
            let err = validate_messages(&video, &[], &c, p).unwrap_err();
            assert!(err.contains("video"), "{p}: {err}");
        }
        let audio = user(vec![ContentBlock::audio_bytes("audio/wav", b"RIFF")]);
        assert!(validate_messages(&audio, &[], &c, Protocol::ChatCompletions).is_ok());
        assert!(validate_messages(&audio, &[], &c, Protocol::Responses).is_err());
        assert!(validate_messages(&audio, &[], &c, Protocol::AnthropicMessages).is_err());
    }

    #[test]
    fn source_kinds_are_checked_per_protocol() {
        let c = caps(
            &[Text, Image, Audio, Document],
            &[Text],
            &["application/pdf"],
        );
        let audio_url = user(vec![ContentBlock::audio_url("https://x/a.wav")]);
        assert!(
            validate_messages(&audio_url, &[], &c, Protocol::ChatCompletions)
                .unwrap_err()
                .contains("cannot carry audio as URL")
        );
        let img_file = user(vec![ContentBlock::image_file_id("file-1")]);
        assert!(validate_messages(&img_file, &[], &c, Protocol::ChatCompletions).is_err());
        assert!(validate_messages(&img_file, &[], &c, Protocol::Responses).is_ok());
        assert!(validate_messages(&img_file, &[], &c, Protocol::AnthropicMessages).is_ok());
        let doc_url = user(vec![ContentBlock::Document {
            source: FilePart {
                media_type: Some("application/pdf".into()),
                data: FileData::Url("https://x/d.pdf".into()),
                filename: None,
            },
            title: None,
            context: None,
            citations: None,
        }]);
        assert!(validate_messages(&doc_url, &[], &c, Protocol::ChatCompletions).is_err());
        assert!(validate_messages(&doc_url, &[], &c, Protocol::Responses).is_ok());
    }

    #[test]
    fn document_mime_types_are_enforced() {
        let c = caps(&[Text, Document], &[Text], &["application/pdf", "text/*"]);
        let pdf = user(vec![ContentBlock::document_bytes(
            "application/pdf",
            b"%PDF",
        )]);
        let txt = user(vec![ContentBlock::document_bytes("text/markdown", b"# hi")]);
        let zip = user(vec![ContentBlock::document_bytes("application/zip", b"PK")]);
        for p in [
            Protocol::ChatCompletions,
            Protocol::Responses,
            Protocol::AnthropicMessages,
        ] {
            assert!(validate_messages(&pdf, &[], &c, p).is_ok());
            assert!(validate_messages(&txt, &[], &c, p).is_ok());
            assert!(
                validate_messages(&zip, &[], &c, p)
                    .unwrap_err()
                    .contains("document_mime_types")
            );
        }
        // No media_type -> cannot be checked.
        let untyped = user(vec![ContentBlock::document_url("https://x/d")]);
        assert!(
            validate_messages(&untyped, &[], &c, Protocol::Responses)
                .unwrap_err()
                .contains("no media_type")
        );
        let any = caps(&[Text, Document], &[Text], &["*/*"]);
        assert!(validate_messages(&untyped, &[], &any, Protocol::Responses).is_ok());
    }

    #[test]
    fn requested_outputs_must_be_declared_and_transportable() {
        let c = caps(&[Text], &[Text, Image, Audio], &[]);
        assert!(validate_messages(&[], &[Text], &c, Protocol::ChatCompletions).is_ok());
        let err = validate_messages(&[], &[Audio], &c, Protocol::ChatCompletions).unwrap_err();
        assert!(
            err.contains(
                "declared, but the `chat_completions` adapter cannot transport audio output"
            ),
            "{err}"
        );
        let err = validate_messages(&[], &[Video], &c, Protocol::ChatCompletions).unwrap_err();
        assert!(err.contains("not declared"), "{err}");
    }

    #[test]
    fn tool_produced_media_vs_model_native_media() {
        let c = caps(&[Text, Image, Document], &[Text], &["application/pdf"]);
        let tool_img = ContentBlock::ToolResult {
            tool_use_id: "t1".into(),
            content: ToolResultContent::Blocks(vec![ContentBlock::image_bytes("image/png", b"x")]),
            is_error: None,
        };
        let msgs = user(vec![tool_img.clone()]);
        // Anthropic carries media in tool results; the other two do not.
        assert!(validate_messages(&msgs, &[], &c, Protocol::AnthropicMessages).is_ok());
        assert!(
            validate_messages(&msgs, &[], &c, Protocol::ChatCompletions)
                .unwrap_err()
                .contains("inside a tool result")
        );
        assert!(validate_messages(&msgs, &[], &c, Protocol::Responses).is_err());
        // Model-native media in an assistant turn is not re-sendable.
        let asst = vec![Message::assistant_blocks(vec![ContentBlock::image_bytes(
            "image/png",
            b"x",
        )])];
        assert!(
            validate_messages(&asst, &[], &c, Protocol::AnthropicMessages)
                .unwrap_err()
                .contains("model-native")
        );
    }

    #[test]
    fn file_data_is_exclusive_and_maps_to_source_kind() {
        let data = FilePart::from_data(Some("image/png".into()), "QQ==");
        assert_eq!(source_kind(&data.data), SourceKind::Data);
        assert_eq!(data.as_data(), Some("QQ=="));
        assert_eq!(data.as_url(), None);
        assert_eq!(data.as_reference(), None);

        let url = FilePart::from_url("https://x");
        assert_eq!(source_kind(&url.data), SourceKind::Url);
        assert_eq!(url.as_data(), None);
        assert_eq!(url.as_url(), Some("https://x"));
        assert_eq!(url.as_reference(), None);

        let reference = FilePart::from_reference("file-1");
        assert_eq!(source_kind(&reference.data), SourceKind::FileId);
        assert_eq!(reference.as_data(), None);
        assert_eq!(reference.as_url(), None);
        assert_eq!(reference.as_reference(), Some("file-1"));
    }

    #[test]
    fn matrix_matches_the_documented_surface() {
        // Locks the table printed in docs/providers.md.
        assert_eq!(
            protocol_support(Protocol::ChatCompletions).inputs,
            &[Text, Image, Audio, Video, Document]
        );
        assert_eq!(
            protocol_support(Protocol::Responses).inputs,
            &[Text, Image, Document]
        );
        assert_eq!(
            protocol_support(Protocol::AnthropicMessages).inputs,
            &[Text, Image, Document]
        );
        assert!(
            protocol_support(Protocol::ChatCompletions)
                .inputs
                .contains(&Video)
        );
        for p in [Protocol::Responses, Protocol::AnthropicMessages] {
            assert_eq!(protocol_support(p).outputs, &[Text]);
            assert!(
                !protocol_support(p).inputs.contains(&Video),
                "{p} does not carry video"
            );
        }
        assert_eq!(protocol_support(Protocol::ChatCompletions).outputs, &[Text]);
        assert_eq!(
            protocol_support(Protocol::AnthropicMessages).tool_result_media,
            &[Image, Document]
        );
    }

    #[test]
    fn mid_conversation_system_role_respects_allow_flag() {
        let mut req = crate::CompletionRequest::new("m");
        req.messages.push(Message::user("hi"));
        req.messages.push(Message::system("in-place note"));

        assert!(req.allow_system_in_messages);
        assert!(validate_request_system_role(&req).is_ok());

        req.allow_system_in_messages = false;
        let err = validate_request_system_role(&req).unwrap_err();
        assert!(matches!(err, bricks_types::BricksError::Unsupported(_)));
        assert!(err.to_string().contains("allow_system_in_messages"));
        assert!(req.instructions.is_none());
    }
}
