// @vitest-environment happy-dom
// Unit tests for the native models.dev UI integration: local SVG logos & Lucide fallback,
// creator-lab vs serving-provider distinction, partial model checklist selection on template
// creation, catalog sync controls, and ModelSelect search + empty-state guidance.
import { createElement } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { flushReact, mountReact, tickReact, type MountedComponent } from './react-test-utils';
import ModalityBadges from '../../src/lib/features/settings/ModalityBadges';
import ModelRow from '../../src/lib/features/settings/ModelRow';
import ModelSelect from '../../src/lib/features/composer/ModelSelect';
import ProviderLogo from '../../src/lib/features/settings/ProviderLogo';
import ProviderTemplatePicker from '../../src/lib/features/settings/ProviderTemplatePicker';
import { setLanguage, t } from '../../src/lib/i18n/i18n';
import type { CatalogModelView } from '../../src/lib/ipc/bindings/CatalogModelView';
import type { CatalogProviderView } from '../../src/lib/ipc/bindings/CatalogProviderView';
import type { CatalogStateView } from '../../src/lib/ipc/bindings/CatalogStateView';
import type { ProviderTemplate } from '../../src/lib/ipc/bindings/ProviderTemplate';
import type { ProviderView } from '../../src/lib/ipc/bindings/ProviderView';
import type { ModelChoice } from '../../src/lib/ipc/engine';
import { catalogStore } from '../../src/lib/state/catalog';

vi.mock('@tauri-apps/api/core', () => {
	class Channel {
		onmessage: ((event: unknown) => void) | null = null;
	}
	return { Channel, invoke: vi.fn().mockResolvedValue(null) };
});
vi.mock('@tauri-apps/api/opener', () => ({ openUrl: vi.fn().mockResolvedValue(undefined) }));

function catalogModel(overrides: Partial<CatalogModelView>): CatalogModelView {
	return {
		id: 'gpt-6.3-astra',
		name: 'GPT-6.3 Astra',
		provider_id: 'openai',
		lab: 'OpenAI',
		lab_logo: 'openai',
		family: 'gpt-astra',
		release_date: '2026-12-11',
		protocol: 'responses',
		endpoint: null,
		context_window: 1_050_000,
		max_input_tokens: 1_050_000,
		max_output_tokens: 128_000,
		reasoning: true,
		reasoning_efforts: ['low', 'medium', 'high'],
		reasoning_toggle: false,
		default_reasoning_effort: 'medium',
		tool_call: true,
		structured_output: true,
		input_modalities: ['text', 'image'],
		output_modalities: ['text'],
		pricing: { input: '8', output: '40', cache_read: '0.4', cache_write: '10' },
		...overrides,
	};
}

const TEMPLATES: ProviderTemplate[] = [
	{
		id: 'openai',
		name: 'OpenAI',
		brand: 'OpenAI',
		logo: 'openai',
		endpoint: 'https://api.openai.com/v1',
		protocol: 'responses',
		key_url: 'https://platform.openai.com/api-keys',
	},
	{
		id: 'opencode-go',
		name: 'OpenCode Go',
		brand: 'OpenCode',
		logo: 'opencode',
		endpoint: 'https://opencode.ai/inference/go/openai/v1',
		protocol: 'chat_completions',
		key_url: 'https://opencode.ai/auth',
	},
];

const CATALOG_PROVIDERS: CatalogProviderView[] = [
	{
		...TEMPLATES[0],
		models: [
			catalogModel({ id: 'gpt-6.3-astra', name: 'GPT-6.3 Astra' }),
			catalogModel({ id: 'gpt-6.1-terra', name: 'GPT-6.1 Terra' }),
		],
	},
	{
		...TEMPLATES[1],
		models: [
			catalogModel({
				id: 'glm-5.4',
				name: 'GLM-5.4',
				provider_id: 'opencode-go',
				lab: 'Z.AI',
				lab_logo: 'zai',
				family: 'glm',
				protocol: 'chat_completions',
			}),
			catalogModel({
				id: 'claude-haiku-5-5',
				name: 'Claude Haiku 5.5',
				provider_id: 'opencode-go',
				lab: 'Anthropic',
				lab_logo: 'anthropic',
				family: 'claude-haiku',
				protocol: 'anthropic_messages',
				endpoint: 'https://opencode.ai/inference/go/anthropic/v1',
			}),
		],
	},
];

const CATALOG_STATE: CatalogStateView = {
	synced_at: '2026-12-17T22:00:00Z',
	source: 'cache',
	syncing: false,
	last_error: null,
	providers: CATALOG_PROVIDERS,
};

let target: HTMLDivElement;
let mounted: MountedComponent<object> | null = null;

beforeEach(() => {
	setLanguage('en');
	target = document.createElement('div');
	document.body.appendChild(target);
});

afterEach(() => {
	mounted?.unmount();
	mounted = null;
	target.remove();
});

describe('ProviderLogo', () => {
	it('renders bundled SVG logos and falls back to Lucide icon when missing', () => {
		for (const slug of ['openai', 'anthropic', 'zai', 'opencode', 'openrouter']) {
			mounted?.unmount();
			mounted = mountReact(ProviderLogo, { target, props: { logo: slug } }) as MountedComponent<object>;
			expect(target.querySelector(`[data-provider-logo="${slug}"]`)).not.toBeNull();
		}

		mounted?.unmount();
		mounted = mountReact(ProviderLogo, { target, props: { logo: 'unknown-brand' } }) as MountedComponent<object>;
		expect(target.querySelector('[data-provider-logo="fallback"]')).not.toBeNull();
	});
});

describe('creator lab vs serving provider', () => {
	it('keeps direct provider non-aggregator and flags aggregator models with creator lab logo', () => {
		const direct: ModelChoice = {
			selection: 'openai/gpt-6.3-astra',
			name: 'GPT-6.3 Astra',
			provider: 'OpenAI',
			profiles: [{ id: 'high', label: 'High' }],
			default_profile: 'high',
			max_input_tokens: 1_050_000,
			input: ['text'],
			priced: true,
		};
		const viaGo: ModelChoice = {
			selection: 'opencode-go/glm-5.4',
			name: 'GLM-5.4',
			provider: 'OpenCode Go',
			profiles: [{ id: 'high', label: 'High' }],
			default_profile: 'high',
			max_input_tokens: 1_000_000,
			input: ['text'],
			priced: true,
		};

		const directMeta = catalogStore.resolveChoicePresentation(direct, CATALOG_PROVIDERS);
		expect(directMeta.labLogo).toBe('openai');
		expect(directMeta.providerLogo).toBe('openai');
		expect(directMeta.displayLogo).toBe('openai');
		expect(directMeta.isAggregator).toBe(false);

		const goMeta = catalogStore.resolveChoicePresentation(viaGo, CATALOG_PROVIDERS);
		expect(goMeta.lab).toBe('Z.AI');
		expect(goMeta.labLogo).toBe('zai');
		expect(goMeta.providerLogo).toBe('opencode');
		expect(goMeta.displayLogo).toBe('opencode');
		expect(goMeta.isAggregator).toBe(true);
	});

	it('renders serving provider logo (not creator lab logo) in ModelSelect and guides to Settings when empty', async () => {
		const onOpenSettings = vi.fn();
		mounted = mountReact(ModelSelect, {
			target,
			props: {
				open: true,
				value: null,
				level: null,
				models: [],
				onOpenSettings,
				onPick: async () => null,
			},
		}) as MountedComponent<object>;
		await tickReact();

		const bodyText = document.body.textContent ?? '';
		expect(bodyText).toContain(t('composer.configureModelsInSettings'));

		mounted.unmount();
		mounted = mountReact(ModelSelect, {
			target,
			props: {
				open: true,
				value: 'opencode-go/glm-5.4',
				level: 'high',
				catalogProviders: CATALOG_PROVIDERS,
				models: [
					{
						selection: 'opencode-go/glm-5.4',
						name: 'GLM-5.4',
						provider: 'OpenCode Go',
						profiles: [{ id: 'high', label: 'High' }],
						default_profile: 'high',
						max_input_tokens: 1_000_000,
						input: ['text'],
						priced: true,
					},
				],
				onPick: async () => null,
			},
		}) as MountedComponent<object>;
		await tickReact();

		expect(target.querySelector('[data-provider-logo="opencode"]')).not.toBeNull();
		expect(target.querySelector('[data-provider-logo="zai"]')).toBeNull();
		expect(document.body.querySelector('[data-provider-logo="zai"]')).toBeNull();
		expect(document.body.querySelector('[data-provider-logo="opencode"]')).not.toBeNull();
		expect(document.body.textContent).toContain(t('composer.viaProvider', { provider: 'OpenCode Go' }));

		// Scrollable list has native vertical overflow and no hover-triggered DropdownMenuSub.
		const list = document.body.querySelector('[data-slot="model-select-list"]');
		expect(list).not.toBeNull();
		expect(list!.className).toContain('overflow-y-auto');
		expect(document.body.querySelector('[data-slot="dropdown-menu-sub"]')).toBeNull();
	});

	it('expands reasoning levels on click without submenus and picks a level cleanly', async () => {
		const onPick = vi.fn().mockResolvedValue(null);
		mounted = mountReact(ModelSelect, {
			target,
			props: {
				open: true,
				value: 'opencode-go/glm-5.4',
				level: 'medium',
				catalogProviders: CATALOG_PROVIDERS,
				models: [
					{
						selection: 'opencode-go/glm-5.4',
						name: 'GLM-5.4',
						provider: 'OpenCode Go',
						profiles: [
							{ id: 'low', label: 'Low' },
							{ id: 'medium', label: 'Medium' },
							{ id: 'high', label: 'High' },
						],
						default_profile: 'medium',
						max_input_tokens: 1_000_000,
						input: ['text'],
						priced: true,
					},
				],
				onPick,
			},
		}) as MountedComponent<object>;
		await tickReact();

		// Click the inline reasoning chip on the model row to expand its levels, then click "High".
		const toggleBtn = document.body.querySelector<HTMLButtonElement>('button[aria-expanded="false"]');
		expect(toggleBtn).not.toBeNull();
		flushReact(() => toggleBtn!.click());
		await tickReact();

		const highBtn = Array.from(document.body.querySelectorAll('button')).find(
			(b) => b.textContent?.trim() === 'High',
		);
		expect(highBtn).toBeDefined();
		flushReact(() => highBtn!.click());
		await tickReact();
		expect(onPick).toHaveBeenCalledWith('opencode-go/glm-5.4', 'high');
	});
});

describe('ProviderTemplatePicker partial selection & refresh', () => {
	it('marks configured providers, allows refreshing catalog, and submits checked subset only', async () => {
		const onRefreshCatalog = vi.fn();
		const onCreate = vi.fn().mockResolvedValue(null);
		const configured: ProviderView[] = [
			{
				id: 'openai',
				name: 'OpenAI',
				endpoint: 'https://api.openai.com/v1',
				protocol: 'responses',
				auth: 'bearer',
				auth_header: null,
				api_key: null,
				has_credentials: true,
				path: null,
				header_names: [],
				logo: 'openai',
				models: [],
			},
		];

		mounted = mountReact(ProviderTemplatePicker, {
			target,
			props: {
				templates: TEMPLATES,
				configuredProviders: configured,
				catalog: CATALOG_STATE,
				onRefreshCatalog,
				onCreate,
				onCustom: vi.fn(),
			},
		}) as MountedComponent<object>;

		expect(target.textContent).toContain(t('settings.catalogSourceCache'));
		expect(target.textContent).toContain(t('settings.configured'));

		const refreshBtn = Array.from(target.querySelectorAll('button')).find((b) =>
			b.textContent?.includes(t('settings.refreshCatalog')),
		);
		expect(refreshBtn).toBeDefined();
		flushReact(() => refreshBtn!.click());
		expect(onRefreshCatalog).toHaveBeenCalledTimes(1);

		// Open OpenCode Go template.
		const goCard = Array.from(target.querySelectorAll('button')).find((b) =>
			b.textContent?.includes('OpenCode Go'),
		);
		expect(goCard).toBeDefined();
		flushReact(() => goCard!.click());
		await tickReact();

		// Both models start selected; uncheck the first checkbox and submit.
		const checkboxes = Array.from(target.querySelectorAll<HTMLButtonElement>('[role="checkbox"]'));
		expect(checkboxes.length).toBe(2);
		flushReact(() => checkboxes[0].click());
		await tickReact();

		const form = target.querySelector('form')!;
		flushReact(() => form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true })));
		await tickReact();

		expect(onCreate).toHaveBeenCalledTimes(1);
		expect(onCreate.mock.calls[0][0].id).toBe('opencode-go');
		expect(onCreate.mock.calls[0][2]).toEqual(['claude-haiku-5-5']);
	});
});

describe('ModalityBadges and ModelRow', () => {
	it('renders colored input and output modality icons in text-image-video-audio-file order', () => {
		mounted = mountReact(ModalityBadges, {
			target,
			props: {
				input: ['video', 'text', 'image', 'document', 'audio'],
				output: ['image', 'text'],
			},
		}) as MountedComponent<object>;

		const inputs = Array.from(target.querySelectorAll('[data-direction="input"]')).map((el) =>
			el.getAttribute('data-modality'),
		);
		const outputs = Array.from(target.querySelectorAll('[data-direction="output"]')).map((el) =>
			el.getAttribute('data-modality'),
		);
		expect(inputs).toEqual(['text', 'image', 'video', 'audio', 'document']);
		expect(outputs).toEqual(['text', 'image']);
		expect(target.querySelector('[data-modality="text"]')?.className).toContain('text-blue');
		expect(target.querySelector('[data-modality="image"]')?.className).toContain('text-emerald');
		expect(target.querySelector('[data-modality="video"]')?.className).toContain('text-orange');
		expect(target.querySelector('[data-modality="audio"]')?.className).toContain('text-purple');
		expect(target.querySelector('[data-modality="document"]')?.className).toContain('text-amber');
	});

	it('shows provider logo and modality icons without Vision/Reasoning/Tools/release date in ModelRow', () => {
		mounted = mountReact(ModelRow, {
			target,
			props: {
				model: {
					id: 'glm-5.4',
					selection: 'opencode-go/glm-5.4',
					name: 'GLM-5.4',
					api_model: 'glm-5.4',
					protocol: 'chat_completions',
					endpoint: null,
					input_modalities: ['text', 'image', 'document'],
					output_modalities: ['text'],
					document_mime_types: ['application/pdf'],
					streaming: true,
					async_tool_calls: true,
					max_input_tokens: 1_000_000,
					max_output_tokens: 64_000,
					enabled: true,
					priced: false,
					pricing: null,
					profiles: [],
				},
				catalogModel: catalogModel({
					id: 'glm-5.4',
					name: 'GLM-5.4',
					provider_id: 'opencode-go',
					lab: 'Z.AI',
					lab_logo: 'zai',
					reasoning: true,
					input_modalities: ['text', 'image', 'document'],
					output_modalities: ['text'],
				}),
				providerLogo: 'opencode',
				providerName: 'OpenCode Go',
				test: null,
				onTest: () => {},
				onEdit: () => {},
				onDelete: () => {},
				onToggle: () => {},
			},
		}) as MountedComponent<object>;

		expect(target.querySelector('[data-provider-logo="opencode"]')).not.toBeNull();
		expect(target.querySelector('[data-provider-logo="zai"]')).toBeNull();
		expect(target.querySelector('[data-slot="modality-badges"]')).not.toBeNull();
		expect(target.textContent).not.toContain(t('settings.vision'));
		expect(target.textContent).not.toContain(t('settings.reasoningCap'));
		expect(target.textContent).not.toContain('2026-12-11');
	});
});
