// ============================================================
// 浏览器兼容性检测（须在 script.js 之前加载）
// 本文件仅使用 ES5 语法，保证在 IE11 等老浏览器中可执行：
// 检测 Promise.allSettled / fetch / EventSource / WeakMap 支持情况，
// 任一缺失则隐藏应用主容器（#app）并显示"升级浏览器"提示框；
// 现代浏览器全部通过，无任何影响。
// 注意：只使用静态 API 探测，不得使用 Function 构造器 / eval——
// 页面 CSP 为 default-src 'self'（无 'unsafe-eval'），会拦截
// Function 构造器，导致所有浏览器（含现代 Chrome）被误判。
// Promise.allSettled 需要 Chrome 71+ / Edge 79+，可等价区分
// Edge 18 这类有 Promise 但不支持 async/await 的环境。
// ============================================================
(function () {
    'use strict';

    var supported =
        typeof Promise !== 'undefined' &&
        typeof Promise.allSettled === 'function' &&
        typeof fetch === 'function' &&
        typeof EventSource === 'function' &&
        typeof WeakMap === 'function';

    // 全部通过：现代浏览器，直接放行
    if (supported) {
        return;
    }

    // 隐藏应用主容器，避免残留空壳
    //（#sidebar 默认在画布外，.modal/.overlay 默认 display:none，均无需处理）
    var app = document.getElementById('app');
    if (app) {
        app.style.display = 'none';
    }

    // 全屏遮罩：纯内联样式，不依赖 style.css，也不受 CSP 限制
    var wrap = document.createElement('div');
    wrap.style.cssText =
        'position:fixed;top:0;left:0;width:100%;height:100%;' +
        'z-index:999999;background:rgba(10,14,20,0.92);' +
        'font-family:"Microsoft YaHei","Segoe UI",Arial,sans-serif;' +
        'text-align:center;';

    // 居中警示卡片（外层 text-align:center + inline-block，IE11 兼容）
    var card = document.createElement('div');
    card.style.cssText =
        'display:inline-block;margin-top:20%;padding:36px 48px;' +
        'max-width:560px;background:#3b1114;' +
        'border:2px solid #dc2626;border-radius:12px;' +
        'box-shadow:0 0 40px rgba(220,38,38,0.35);box-sizing:border-box;';

    var title = document.createElement('div');
    title.style.cssText =
        'font-size:26px;font-weight:bold;color:#fca5a5;margin-bottom:18px;';
    title.innerHTML = '当前浏览器版本过低';

    var text = document.createElement('div');
    text.style.cssText = 'font-size:18px;line-height:1.8;color:#fecaca;';
    text.innerHTML =
        '无法加载本页面。<br>' +
        '请安装现代浏览器（如最新版 Chrome 或 Edge）后重试。';

    card.appendChild(title);
    card.appendChild(text);
    wrap.appendChild(card);
    document.body.appendChild(wrap);
})();
