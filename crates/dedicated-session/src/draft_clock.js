(() => {
    if (window !== window.top || location.origin !== 'https://qianchuan.jinritemai.com' ||
        location.pathname.replace(/\/$/, '') !== '/create-ad/overall-product') return;
    const request = window.requestAnimationFrame.bind(window);
    const cancel = window.cancelAnimationFrame.bind(window);
    const pending = new Map();
    window.requestAnimationFrame = callback => {
        if (!document.hidden || typeof callback !== 'function') return request(callback);
        const id = request(time => finish(time));
        const timer = setTimeout(() => finish(performance.now()), 50);
        pending.set(id, timer);
        function finish(time) {
            if (!pending.delete(id)) return;
            clearTimeout(timer);
            cancel(id);
            callback.call(window, time);
        }
        return id;
    };
    window.cancelAnimationFrame = id => {
        if (pending.has(id)) {
            clearTimeout(pending.get(id));
            pending.delete(id);
        }
        cancel(id);
    };
})()