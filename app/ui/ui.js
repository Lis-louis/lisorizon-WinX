// 画面の部品：要素を作る・メニュー・浮かぶ窓・シート・知らせ・Markdown

const T = window.__TAURI__;

// 子に null や false を渡したら飛ばす（条件つきで部品を並べるため）
const _replaceChildren = Element.prototype.replaceChildren;
Element.prototype.replaceChildren = function (...kids) {
  return _replaceChildren.apply(this, kids.flat(Infinity).filter((k) => k !== null && k !== undefined && k !== false));
};
const invoke = (cmd, args) => T.core.invoke(cmd, args || {});

/** 要素を作る：h('div.cls#id', {attrs}, children...) */
function h(tag, attrs, ...kids) {
  const m = tag.match(/^([a-z0-9]+)?((?:[.#][\w-]+)*)$/i);
  const el = document.createElement(m[1] || 'div');
  for (const p of (m[2] || '').match(/[.#][\w-]+/g) || []) {
    if (p[0] === '.') el.classList.add(p.slice(1));
    else el.id = p.slice(1);
  }
  if (attrs && (typeof attrs !== 'object' || attrs instanceof Node || Array.isArray(attrs))) {
    kids.unshift(attrs);
    attrs = null;
  }
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v === undefined || v === null || v === false) continue;
    if (k.startsWith('on')) el.addEventListener(k.slice(2), v);
    else if (k === 'style' && typeof v === 'object') Object.assign(el.style, v);
    else if (k in el && k !== 'list' && k !== 'type') el[k] = v;
    else el.setAttribute(k, v === true ? '' : v);
  }
  append(el, kids);
  return el;
}
function append(el, kids) {
  for (const k of kids.flat(Infinity)) {
    if (k === null || k === undefined || k === false) continue;
    el.append(k instanceof Node ? k : document.createTextNode(String(k)));
  }
}
function icon(name, cls) {
  const ns = 'http://www.w3.org/2000/svg';
  const s = document.createElementNS(ns, 'svg');
  s.setAttribute('class', 'i' + (cls ? ' ' + cls : ''));
  const u = document.createElementNS(ns, 'use');
  u.setAttribute('href', '#i-' + name);
  s.append(u);
  return s;
}
const esc = (s) => String(s).replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);
const fmtTokens = (n) => (n >= 1000 ? (n / 1000).toFixed(1) + 'k' : String(n));

// MARK: 浮かぶもの

const layer = document.getElementById('layer');
let openPop = null;

function closePop() {
  if (openPop) {
    openPop.el.remove();
    document.removeEventListener('mousedown', openPop.away, true);
    document.removeEventListener('keydown', openPop.key, true);
    openPop = null;
  }
}

/** anchor のそばに出す。外を押すか Esc で閉じる */
function popover(anchor, content, place = 'below') {
  closePop();
  const el = h('div.pop', content);
  layer.append(el);
  const r = anchor.getBoundingClientRect();
  const w = el.offsetWidth, ht = el.offsetHeight;
  let x = Math.min(Math.max(8, r.left), innerWidth - w - 8);
  let y = place === 'above' ? r.top - ht - 6 : r.bottom + 6;
  if (y + ht > innerHeight - 8) y = Math.max(8, r.top - ht - 6);
  if (y < 8) y = 8;
  el.style.left = x + 'px';
  el.style.top = y + 'px';
  const away = (e) => {
    if (!el.contains(e.target) && !anchor.contains(e.target)) closePop();
  };
  const key = (e) => {
    if (e.key === 'Escape') {
      e.stopPropagation();
      closePop();
    }
  };
  document.addEventListener('mousedown', away, true);
  document.addEventListener('keydown', key, true);
  openPop = { el, away, key, anchor };
  return el;
}

/**
 * メニュー。items: {label, icon, on (チェック), off (使えない), danger, run} / '-' / {header}
 */
function menu(anchor, items, place) {
  if (openPop && openPop.anchor === anchor) return closePop();
  const el = h('div.menu');
  for (const it of items) {
    if (!it) continue;
    if (it === '-') {
      el.append(h('div.sep'));
      continue;
    }
    if (it.header) {
      el.append(h('div.label', it.header));
      continue;
    }
    const row = h('div.item' + (it.off ? '.off' : '') + (it.danger ? '.danger' : ''), h('span.mark', it.on ? '✓' : ''), it.icon ? icon(it.icon) : null, h('span', it.label));
    if (!it.off)
      row.addEventListener('click', () => {
        closePop();
        it.run && it.run();
      });
    el.append(row);
  }
  popover(anchor, el, place);
}

/** 右クリックのメニュー（場所に出す） */
function contextMenu(e, items) {
  e.preventDefault();
  const a = h('div', { style: { position: 'fixed', left: e.clientX + 'px', top: e.clientY + 'px', width: '1px', height: '1px' } });
  document.body.append(a);
  menu(a, items);
  setTimeout(() => a.remove(), 0);
}

/** シート（真ん中に出す大きな窓）。閉じる関数を返す */
function sheet(content, { onClose, dismissable = true } = {}) {
  closePop();
  const scrim = h('div.scrim');
  scrim.append(content);
  layer.append(scrim);
  const close = () => {
    scrim.remove();
    document.removeEventListener('keydown', key, true);
    onClose && onClose();
  };
  const key = (e) => {
    if (e.key === 'Escape' && dismissable && !openPop && scrim === layer.lastElementChild) {
      e.preventDefault();
      close();
    }
  };
  document.addEventListener('keydown', key, true);
  if (dismissable) scrim.addEventListener('mousedown', (e) => e.target === scrim && close());
  return close;
}

/** 知らせ・たずねる小さな窓。buttons: [{label, primary, danger, cancel, run}] */
function alertBox(title, message, buttons, extra) {
  let close;
  const box = h(
    'div.sheet.alert',
    h('img', { src: 'app-icon.png', style: { width: '56px', height: '56px' } }),
    h('h3', title),
    message ? h('p.selectable', message) : null,
    extra || null,
    h(
      'div.buttons',
      buttons.map((b) =>
        h('button.btn' + (b.primary ? '.primary' : '') + (b.danger ? '.danger' : ''), {
          onclick: () => {
            close();
            b.run && b.run();
          },
        }, b.label),
      ),
    ),
  );
  close = sheet(box, {
    onClose: () => {
      const c = buttons.find((b) => b.cancel);
      if (c && !c._ran && c.onDismiss) c.onDismiss();
    },
  });
  const def = box.querySelector('.primary');
  box.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' && !e.isComposing && def && !e.target.matches('textarea')) {
      e.preventDefault();
      def.click();
    }
  });
  setTimeout(() => (box.querySelector('input') || def || box.querySelector('button')).focus(), 0);
  return close;
}

// MARK: 書式の部品

function toggle(checked, onchange, disabled) {
  const input = h('input', { type: 'checkbox', checked: !!checked, disabled: !!disabled, onchange: (e) => onchange(e.target.checked) });
  return h('label.switch', input, h('span'));
}
function select(value, options, onchange, disabled) {
  const s = h('select', { disabled: !!disabled, onchange: (e) => onchange(e.target.value) }, options.map(([v, label]) => h('option', { value: String(v) }, label)));
  s.value = String(value);
  return s;
}
function line(label, ...right) {
  return h('div.line', h('div.lbl', label), ...right);
}
function note(text) {
  return h('div.caption.note', text);
}
function section(title, rows, footNote) {
  return h('div.section', title ? h('div.head', title) : null, h('div.card', rows), footNote ? h('div.caption.foot-note', footNote) : null);
}
function stepper(value, min, max, step, onchange) {
  const set = (v) => onchange(Math.max(min, Math.min(max, v)));
  return h('span.stepper', h('button', { onclick: () => set(value - step), disabled: value <= min }, '−'), h('button', { onclick: () => set(value + step), disabled: value >= max }, '+'));
}

// MARK: Markdown（安全に：まず HTML を逃がしてから、よく使う書き方だけを形にする）

function inlineMd(s) {
  // s はすでに逃がした文
  const codes = [];
  s = s.replace(/`([^`\n]+)`/g, (_, c) => {
    codes.push(c);
    return '\u0000' + (codes.length - 1) + '\u0000';
  });
  s = s
    .replace(/\*\*([^*\n]+)\*\*/g, '<b>$1</b>')
    .replace(/(^|[^*\w])\*([^*\n]+)\*(?!\w)/g, '$1<i>$2</i>')
    .replace(/~~([^~\n]+)~~/g, '<s>$1</s>')
    .replace(/\[([^\]\n]+)\]\((https?:\/\/[^)\s]+)\)/g, (_, t, u) => `<a data-href="${u}">${t}</a>`);
  return s.replace(/\u0000(\d+)\u0000/g, (_, i) => `<code>${codes[+i]}</code>`);
}

function markdown(text) {
  const out = [];
  const parts = String(text).split(/^```[^\n]*\n?/m);
  // 偶数番目はふつうの文、奇数番目はコード
  parts.forEach((p, i) => {
    if (i % 2 === 1) {
      out.push('<pre><code>' + esc(p.replace(/\n$/, '')) + '</code></pre>');
      return;
    }
    const lines = esc(p).split('\n').map((l) => {
      let m;
      if ((m = l.match(/^(#{1,4})\s+(.*)$/))) return `<h${m[1].length}>${inlineMd(m[2])}</h${m[1].length}>`;
      if ((m = l.match(/^&gt;\s?(.*)$/))) return `<blockquote>${inlineMd(m[1])}</blockquote>`;
      if ((m = l.match(/^(\s*)[-*]\s+(.*)$/))) return `${m[1]}• ${inlineMd(m[2])}`;
      if (/^\s*(-{3,}|\*{3,})\s*$/.test(l)) return '<hr>';
      return inlineMd(l);
    });
    out.push(lines.join('\n'));
  });
  // コードの前後の余分な改行を詰める
  return out.join('').replace(/\n?(<pre>)/g, '$1').replace(/(<\/pre>)\n?/g, '$1');
}

function mdEl(text, cls = '') {
  const el = h('div.md' + cls);
  el.innerHTML = markdown(text);
  el.addEventListener('click', (e) => {
    const a = e.target.closest('a[data-href]');
    if (a) invoke('open_link', { url: a.dataset.href });
  });
  return el;
}

function diffEl(d) {
  return h(
    'div.box.diff.mono.selectable',
    d.split('\n').map((l) => {
      const add = l.startsWith('+') && !l.startsWith('+++');
      const del = l.startsWith('-') && !l.startsWith('---');
      return h('div' + (add ? '.add' : del ? '.del' : ''), l || ' ');
    }),
  );
}

// MARK: 星（飾り。動かさない）

function unit(i, salt) {
  const x = Math.sin(i * 12.9898 + salt * 78.233) * 43758.5453;
  return x - Math.floor(x);
}

function starField(canvas, count, color) {
  const dpr = devicePixelRatio || 1;
  const w = canvas.clientWidth, ht = canvas.clientHeight;
  canvas.width = w * dpr;
  canvas.height = ht * dpr;
  const c = canvas.getContext('2d');
  c.scale(dpr, dpr);
  for (let i = 0; i < count; i++) {
    const r = 0.6 + 1.2 * Math.pow(unit(i, 3), 3);
    c.globalAlpha = 0.25 + 0.55 * unit(i, 4);
    c.fillStyle = color;
    c.beginPath();
    c.arc(unit(i, 1) * w + r, unit(i, 2) * ht + r, r, 0, Math.PI * 2);
    c.fill();
  }
}

async function chooseFolder(title) {
  const r = await T.dialog.open({ directory: true, multiple: false, title });
  return typeof r === 'string' ? r : null;
}
async function chooseFiles() {
  const r = await T.dialog.open({ directory: false, multiple: true, title: L('ファイルを添える（文・PDF・画像）', 'Attach files (text, PDF, images)') });
  return Array.isArray(r) ? r : r ? [r] : [];
}
/** ホームの中なら ~ で短く見せる */
function tilde(p) {
  if (!p) return '';
  const m = p.match(/^[A-Z]:\\Users\\[^\\]+/i);
  return m ? '~' + p.slice(m[0].length) : p;
}
