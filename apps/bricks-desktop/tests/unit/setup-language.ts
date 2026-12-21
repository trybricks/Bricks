// Setup of every unit test file: the interface is shown in French here, so the rendered
// assertions keep their French wording and the French catalogue is exercised. The
// default (English) is covered by i18n.test.ts, which resets the module.
import { setLanguage } from '$lib/i18n/i18n';

setLanguage('fr');

// happy-dom rejects Animation.finished with AbortError on cancel(); motion-dom
// calls cancel() during cleanup without attaching a handler, which fails Vitest.
const Anim = (
	globalThis as { Animation?: { prototype: { cancel: () => void; finished?: Promise<unknown> } } }
).Animation;
if (Anim?.prototype?.cancel) {
	const originalCancel = Anim.prototype.cancel;
	Anim.prototype.cancel = function (this: { finished?: Promise<unknown> }) {
		this.finished?.catch(() => {});
		return originalCancel.call(this);
	};
}
