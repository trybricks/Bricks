//! bricks-tools-derive: Proc macro for deriving the Tool trait.
//!
//! Usage:
//! ```ignore
//! #[derive(Tool)]
//! #[tool(name = "my_tool", description = "Does something", read_only = true)]
//! struct MyTool;
//!
//! #[async_trait]
//! impl ToolExecute for MyTool {
//!     type Input = MyInput;
//!     async fn run(&self, input: MyInput, ctx: &ToolContext) -> ToolResult { ... }
//! }
//! ```

use proc_macro::TokenStream;
use quote::quote;
use syn::{DeriveInput, parse_macro_input};

#[proc_macro_derive(Tool, attributes(tool))]
pub fn derive_tool(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    let name = &input.ident;

    // Parse #[tool(...)] attributes
    let mut tool_name = name.to_string().to_lowercase();
    let mut tool_description = String::new();
    let mut tool_read_only = false;
    let mut tool_category = quote! { bricks_tools::ToolCategory::Custom };

    for attr in &input.attrs {
        if !attr.path().is_ident("tool") {
            continue;
        }
        let parsed = attr.parse_nested_meta(|meta| {
            let value = meta.value()?;
            if meta.path.is_ident("read_only") {
                tool_read_only = value.parse::<syn::LitBool>()?.value;
                return Ok(());
            }
            let val = value.parse::<syn::LitStr>()?.value();
            if meta.path.is_ident("name") {
                tool_name = val;
            } else if meta.path.is_ident("description") {
                tool_description = val;
            } else if meta.path.is_ident("category") {
                tool_category = match val.as_str() {
                    "filesystem" => quote! { bricks_tools::ToolCategory::FileSystem },
                    "shell" => quote! { bricks_tools::ToolCategory::Shell },
                    "web" => quote! { bricks_tools::ToolCategory::Web },
                    "memory" => quote! { bricks_tools::ToolCategory::Memory },
                    "orchestration" => quote! { bricks_tools::ToolCategory::Orchestration },
                    "mcp" => quote! { bricks_tools::ToolCategory::Mcp },
                    _ => quote! { bricks_tools::ToolCategory::Custom },
                };
            } else {
                return Err(meta.error("expected `name`, `description`, `read_only` or `category`"));
            }
            Ok(())
        });
        if let Err(e) = parsed {
            return e.to_compile_error().into();
        }
    }

    let expanded = quote! {
        #[async_trait::async_trait]
        impl bricks_tools::Tool for #name {
            fn name(&self) -> &str {
                #tool_name
            }

            fn description(&self) -> &str {
                #tool_description
            }

            fn is_read_only(
                &self,
                _input: &serde_json::Value,
                _ctx: &bricks_tools::ToolContext,
            ) -> bool {
                #tool_read_only
            }

            fn category(&self) -> bricks_tools::ToolCategory {
                #tool_category
            }

            fn input_schema(&self) -> serde_json::Value {
                let schema = schemars::schema_for!(
                    <Self as bricks_tools::ToolExecute>::Input
                );
                serde_json::to_value(schema).unwrap_or(serde_json::json!({}))
            }

            async fn execute(
                &self,
                input: serde_json::Value,
                ctx: &bricks_tools::ToolContext,
            ) -> bricks_tools::ToolResult {
                match serde_json::from_value::<<Self as bricks_tools::ToolExecute>::Input>(input) {
                    Ok(typed_input) => {
                        <Self as bricks_tools::ToolExecute>::run(self, typed_input, ctx).await
                    }
                    Err(e) => bricks_tools::ToolResult::error(
                        format!("Invalid input for '{}': {}", #tool_name, e)
                    ),
                }
            }
        }
    };

    TokenStream::from(expanded)
}
