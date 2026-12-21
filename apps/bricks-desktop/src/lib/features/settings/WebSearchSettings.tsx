import { useCallback, useEffect, useId, useMemo, useState } from 'react';
import { Badge } from '$lib/components/ui/badge';
import { Field, FieldError, FieldLabel } from '$lib/components/ui/field';
import { Input } from '$lib/components/ui/input';
import { KeyReveal } from '$lib/components/react-bits/KeyReveal';
import {
	Select,
	SelectContent,
	SelectItem,
	SelectTrigger,
	SelectValue,
} from '$lib/components/ui/select';
import { Switch } from '$lib/components/ui/switch';
import { SettingsGroup } from '$lib/features/settings/SettingsGroup';
import { SortableList, type SortableListItemData } from '$lib/features/settings/SortableList';
import { t, useLanguage } from '$lib/i18n/i18n';
import type { WebSearchSettingsPatch } from '$lib/ipc/bindings/WebSearchSettingsPatch';
import type { WebSearchSettingsView } from '$lib/ipc/bindings/WebSearchSettingsView';
import { webSearchSettingsGet, webSearchSettingsSet } from '$lib/ipc/client';

const PROVIDER_ORDER = ['tavily', 'brave', 'exa', 'duckduckgo', 'ddg_lite', 'searxng'] as const;

function providerLabel(id: string): string {
	switch (id) {
		case 'duckduckgo':
			return t('settings.webSearchProviderDuckDuckGo');
		case 'ddg_lite':
			return t('settings.webSearchProviderDdgLite');
		case 'tavily':
			return t('settings.webSearchProviderTavily');
		case 'brave':
			return t('settings.webSearchProviderBrave');
		case 'exa':
			return t('settings.webSearchProviderExa');
		case 'searxng':
			return t('settings.webSearchProviderSearxng');
		default:
			return id;
	}
}

export default function WebSearchSettings() {
	useLanguage();

	const nativeLabelId = useId();
	const nativeHintId = useId();

	const [view, setView] = useState<WebSearchSettingsView | null>(null);
	const [selectedProvider, setSelectedProvider] = useState<string>('duckduckgo');
	const [keyDraft, setKeyDraft] = useState<string>('');
	const [endpointDraft, setEndpointDraft] = useState<string>('');
	const [saving, setSaving] = useState(false);
	const [error, setError] = useState<string | null>(null);
	const [keyError, setKeyError] = useState<string | null>(null);
	const [fallbackError, setFallbackError] = useState<string | null>(null);

	const syncDraftsForProvider = useCallback(
		(nextView: WebSearchSettingsView, providerId: string) => {
			const entry = nextView.providers.find((p) => p.id === providerId);
			setKeyDraft(entry?.api_key ?? '');
			setEndpointDraft(entry?.endpoint ?? '');
			setKeyError(
				entry?.needs_key && !entry.has_api_key && !entry.api_key_env
					? t('settings.webSearchNoApiKey')
					: null,
			);
		},
		[],
	);

	useEffect(() => {
		let cancelled = false;
		webSearchSettingsGet()
			.then((loaded) => {
				if (cancelled) return;
				setView(loaded);
				setSelectedProvider(loaded.provider);
				setError(loaded.error);
				syncDraftsForProvider(loaded, loaded.provider);
			})
			.catch((err) => {
				if (cancelled) return;
				setError(err instanceof Error ? err.message : String(err));
			});
		return () => {
			cancelled = true;
		};
	}, [syncDraftsForProvider]);

	const persist = useCallback(
		async (
			patch: Partial<WebSearchSettingsPatch>,
			nextSelected?: string,
			errorTarget: 'key' | 'fallback' = 'key',
		): Promise<boolean> => {
			setSaving(true);
			setError(null);
			setFallbackError(null);
			try {
				const next = await webSearchSettingsSet({
					native_web_search: null,
					provider: null,
					fallback: null,
					providers: [],
					...patch,
				});
				const activeProvider = nextSelected ?? next.provider;
				setView(next);
				setSelectedProvider(activeProvider);
				syncDraftsForProvider(next, activeProvider);
				return true;
			} catch (err) {
				const msg = err instanceof Error ? err.message : String(err);
				if (errorTarget === 'fallback') {
					setFallbackError(msg);
				} else {
					setKeyError(msg);
				}
				return false;
			} finally {
				setSaving(false);
			}
		},
		[syncDraftsForProvider],
	);

	const activeEntry = useMemo(
		() => view?.providers.find((p) => p.id === selectedProvider) ?? null,
		[view, selectedProvider],
	);

	const fallbackItems = useMemo<SortableListItemData[]>(() => {
		if (!view) return [];
		const candidates = PROVIDER_ORDER.filter((id) => id !== selectedProvider);
		const enabledIds = view.fallback.filter((id) => id !== selectedProvider);
		const inactiveIds = candidates.filter((id) => !enabledIds.includes(id));

		return [
			...enabledIds.map((id) => ({
				id,
				label: providerLabel(id),
				enabled: true,
				disabled: saving,
			})),
			...inactiveIds.map((id) => {
				const entry = view.providers.find((p) => p.id === id);
				const missingKey = Boolean(
					entry?.needs_key && !entry.has_api_key && !entry.api_key_env,
				);
				return {
					id,
					label: providerLabel(id),
					enabled: false,
					disabled: saving || missingKey,
					hint: missingKey ? t('settings.webSearchNoApiKey') : undefined,
				};
			}),
		];
	}, [view, selectedProvider, saving]);

	if (!view) {
		return error ? (
			<p
				role="alert"
				className="rounded-xl border border-destructive/30 bg-destructive/10 px-4 py-3 text-ui text-pretty text-destructive"
			>
				{error}
			</p>
		) : null;
	}

	const handlePrimaryChange = (nextId: string) => {
		const entry = view.providers.find((p) => p.id === nextId);
		const nextFallback = view.fallback.filter((id) => id !== nextId);
		setSelectedProvider(nextId);
		setFallbackError(null);
		syncDraftsForProvider(view, nextId);

		// Keyed providers without a stored key or env var cannot be persisted yet;
		// keep the selection active locally so the user can enter their key right below.
		if (entry?.needs_key && !entry.has_api_key && !entry.api_key_env) {
			return;
		}
		void persist({ provider: nextId, fallback: nextFallback }, nextId);
	};

	const commitKey = async () => {
		if (!activeEntry?.needs_key) return;
		const trimmed = keyDraft.trim();
		const savedKey = activeEntry.api_key ?? '';

		if (!trimmed) {
			if (!activeEntry.api_key_env) {
				setKeyError(t('settings.webSearchNoApiKey'));
			}
			if (selectedProvider === view.provider && savedKey) {
				await persist({
					providers: [
						{
							id: selectedProvider,
							api_key: '',
							api_key_env: null,
							endpoint: null,
							mode: null,
						},
					],
				});
			}
			return;
		}

		if (trimmed === savedKey && selectedProvider === view.provider) {
			setKeyError(null);
			return;
		}

		const nextFallback = view.fallback.filter((id) => id !== selectedProvider);
		await persist(
			{
				provider: selectedProvider,
				fallback: nextFallback,
				providers: [
					{
						id: selectedProvider,
						api_key: trimmed,
						api_key_env: null,
						endpoint: null,
						mode: null,
					},
				],
			},
			selectedProvider,
		);
	};

	const commitEndpoint = async () => {
		if (selectedProvider !== 'searxng' || !activeEntry) return;
		const trimmed = endpointDraft.trim();
		if (trimmed === activeEntry.endpoint && selectedProvider === view.provider) return;
		const nextFallback = view.fallback.filter((id) => id !== 'searxng');
		await persist(
			{
				provider: 'searxng',
				fallback: nextFallback,
				providers: [
					{
						id: 'searxng',
						api_key: null,
						api_key_env: null,
						endpoint: trimmed,
						mode: null,
					},
				],
			},
			'searxng',
		);
	};

	const handleFallbackReorder = (enabledIds: string[]) => {
		const canIncludeSelected =
			!activeEntry?.needs_key || activeEntry.has_api_key || Boolean(activeEntry.api_key_env);
		void persist(
			canIncludeSelected
				? { provider: selectedProvider, fallback: enabledIds }
				: { fallback: enabledIds },
			selectedProvider,
			'fallback',
		);
	};

	const handleFallbackToggle = (id: string, enabled: boolean) => {
		const current = view.fallback.filter((f) => f !== selectedProvider);
		const next = enabled
			? current.includes(id)
				? current
				: [...current, id]
			: current.filter((f) => f !== id);
		const canIncludeSelected =
			!activeEntry?.needs_key || activeEntry.has_api_key || Boolean(activeEntry.api_key_env);
		void persist(
			canIncludeSelected
				? { provider: selectedProvider, fallback: next }
				: { fallback: next },
			selectedProvider,
			'fallback',
		);
	};

	return (
		<div className="flex flex-col gap-6">
			{error && (
				<div
					role="alert"
					className="rounded-xl border border-destructive/30 bg-destructive/10 px-4 py-3 text-ui text-pretty text-destructive"
				>
					{error}
				</div>
			)}

			<SettingsGroup title={t('settings.webSearchNativeGroup')}>
				<div className="flex items-start justify-between gap-4 px-4 py-3">
					<div className="flex flex-col gap-0.5">
						<p id={nativeLabelId} className="text-ui font-medium text-foreground">
							{t('settings.webSearchNativeLabel')}
						</p>
						<p id={nativeHintId} className="text-xs text-muted-foreground">
							{t('settings.webSearchNativeHint')}
						</p>
					</div>
					<Switch
						aria-labelledby={nativeLabelId}
						aria-describedby={nativeHintId}
						checked={view.native_web_search}
						disabled={saving}
						onCheckedChange={(checked) => {
							void persist({ native_web_search: checked }, selectedProvider);
						}}
					/>
				</div>
			</SettingsGroup>

			<SettingsGroup title={t('settings.webSearchEnginesGroup')}>
				<div className="flex flex-col gap-3 px-4 py-3.5">
					<div className="flex flex-wrap items-center justify-between gap-4">
						<div className="flex flex-col gap-0.5">
							<p className="text-ui font-medium text-foreground">
								{t('settings.webSearchPrimaryProvider')}
							</p>
							<p className="text-xs text-muted-foreground">
								{t('settings.webSearchPrimaryProviderHint')}
							</p>
						</div>
						<Select
							value={selectedProvider}
							disabled={saving}
							onValueChange={handlePrimaryChange}
						>
							<SelectTrigger
								className="w-48 shrink-0 rounded-xl"
								aria-label={t('settings.webSearchPrimaryProvider')}
							>
								<SelectValue />
							</SelectTrigger>
							<SelectContent>
								{PROVIDER_ORDER.map((id) => (
									<SelectItem key={id} value={id}>
										{providerLabel(id)}
									</SelectItem>
								))}
							</SelectContent>
						</Select>
					</div>

					{activeEntry?.needs_key && (
						<Field className="gap-1.5 pt-1" data-invalid={Boolean(keyError) || undefined}>
							<div className="flex items-center justify-between gap-2">
								<FieldLabel htmlFor="web-search-api-key" className="text-ui font-medium text-foreground">
									{t('settings.webSearchApiKeyLabel')}
								</FieldLabel>
								{activeEntry.api_key_env && (
									<Badge variant="outline">
										{t('settings.webSearchKeyEnvTag', { env: activeEntry.api_key_env })}
									</Badge>
								)}
							</div>
							<KeyReveal
								id="web-search-api-key"
								label={t('settings.webSearchApiKeyLabel')}
								mode="hold"
								value={keyDraft}
								disabled={saving}
								copyable
								hideAfter={5000}
								prefix={3}
								suffix={4}
								width="100%"
								radius={16}
								aria-invalid={Boolean(keyError)}
								placeholder={t('settings.webSearchNewKeyPlaceholder')}
								onChange={(e) => {
									setKeyDraft(e.target.value);
									if (e.target.value.trim()) {
										setKeyError(null);
									}
								}}
								onBlur={() => {
									void commitKey();
								}}
								onKeyDown={(e) => {
									if (e.key === 'Enter') {
										e.currentTarget.blur();
									}
								}}
							/>
							{keyError && <FieldError>{keyError}</FieldError>}
						</Field>
					)}

					{selectedProvider === 'searxng' && (
						<Field className="gap-1.5 pt-1">
							<FieldLabel htmlFor="web-search-endpoint" className="text-ui font-medium text-foreground">
								{t('settings.webSearchEndpointLabel')}
							</FieldLabel>
							<Input
								id="web-search-endpoint"
								type="url"
								value={endpointDraft}
								disabled={saving}
								className="rounded-xl"
								onChange={(e) => setEndpointDraft(e.target.value)}
								onBlur={() => {
									void commitEndpoint();
								}}
								onKeyDown={(e) => {
									if (e.key === 'Enter') {
										e.currentTarget.blur();
									}
								}}
								placeholder="https://search.example.com/search"
							/>
						</Field>
					)}
				</div>

				<div className="flex flex-col gap-3 px-4 py-3.5">
					<div className="flex flex-col gap-0.5">
						<p className="text-ui font-medium text-foreground">
							{t('settings.webSearchFallbacks')}
						</p>
						<p className="text-xs text-muted-foreground">
							{t('settings.webSearchFallbacksHint')}
						</p>
					</div>
					<SortableList
						items={fallbackItems}
						onReorder={handleFallbackReorder}
						onToggle={handleFallbackToggle}
						getToggleLabel={(provider) =>
							t('settings.webSearchFallbackToggle', { provider })
						}
					/>
					{fallbackError && <FieldError>{fallbackError}</FieldError>}
				</div>
			</SettingsGroup>
		</div>
	);
}
