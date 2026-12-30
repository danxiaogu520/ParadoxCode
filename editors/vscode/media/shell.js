// Each mounted renderer shares one VS Code API handle with the tab bar.
(() => {
    const api = acquireVsCodeApi();
    const page = Number(document.currentScript.dataset.page);
    window.previewApi = {
        getState: () => api.getState(),
        setState: value => api.setState(value),
        postMessage: message => api.postMessage({ ...message, page }),
    };
})();
document.addEventListener('DOMContentLoaded', () => {
    const api = window.previewApi;
    const send = (action, value) => api.postMessage({ type: 'previewControl', action, value });
    const pin = document.getElementById('preview-pin');
    document.getElementById('preview-nav').addEventListener('click', event => {
        const button = event.target.closest('button');
        if (!button) return;
        if (button.dataset.kind) {
            if (button.getAttribute('aria-pressed') === 'true') return;
            window.dispatchEvent(new Event('previewLeave'));
            send('tab', button.dataset.kind);
        } else if (button === pin) {
            const pinned = pin.getAttribute('aria-pressed') !== 'true';
            pin.setAttribute('aria-pressed', String(pinned));
            pin.title = pinned ? pin.dataset.follow : pin.dataset.pin;
            pin.setAttribute('aria-label', pin.title);
            send('pin', pinned);
        } else if (button.id === 'preview-refresh') {
            send('refresh');
        } else if (button.id === 'preview-open') {
            send('open');
        }
    });
    document.getElementById('preview-events')?.addEventListener('change', e => send('event', Number(e.target.value)));
    document.getElementById('preview-source')?.addEventListener('click', () => send('source'));
});
