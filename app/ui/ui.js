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
  s.setAttribute('aria-hidden', 'true'); // 飾り。読み上げるのはボタンの文か title
  const u = document.createElementNS(ns, 'use');
  u.setAttribute('href', '#i-' + name);
  s.append(u);
  return s;
}
/** ボタンでない行を、キーボード（Tab・Enter・スペース）でも押せるようにする */
function pressable(el, role = 'button') {
  el.setAttribute('role', role);
  el.tabIndex = 0;
  el.addEventListener('keydown', (e) => {
    if (e.target !== el || (e.key !== 'Enter' && e.key !== ' ')) return;
    e.preventDefault();
    el.click();
  });
  return el;
}
const esc = (s) => String(s).replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);
const fmtTokens = (n) => (n >= 1000 ? (n / 1000).toFixed(1) + 'k' : String(n));

// MARK: 浮かぶもの

const layer = document.getElementById('layer');
let openPop = null;

function closePop() {
  if (openPop) {
    const { el, back } = openPop;
    const inside = el.contains(document.activeElement);
    el.remove();
    if (inside && back && back.isConnected) back.focus(); // 開く前にいた所へ戻す
    document.removeEventListener('mousedown', openPop.away, true);
    document.removeEventListener('keydown', openPop.key, true);
    openPop = null;
  }
}

/** anchor のそばに出す。外を押すか Esc で閉じる */
function popover(anchor, content, place = 'below') {
  closePop();
  const back = document.activeElement;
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
  openPop = { el, away, key, anchor, back };
  return el;
}

/**
 * メニュー。items: {label, icon, on (チェック), off (使えない), danger, run} / '-' / {header}
 */
function menu(anchor, items, place) {
  if (openPop && openPop.anchor === anchor) return closePop();
  const el = h('div.menu', { role: 'menu' });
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
    row.setAttribute('role', it.on === undefined ? 'menuitem' : 'menuitemcheckbox');
    if (it.on !== undefined) row.setAttribute('aria-checked', String(!!it.on));
    if (it.off) row.setAttribute('aria-disabled', 'true');
    else row.tabIndex = -1;
    if (!it.off)
      row.addEventListener('click', () => {
        closePop();
        it.run && it.run();
      });
    el.append(row);
  }
  // 上下・Home・End で選び、Enter かスペースで決める
  el.addEventListener('keydown', (e) => {
    const rows = [...el.querySelectorAll('.item:not(.off)')];
    const at = rows.indexOf(document.activeElement);
    const to = { ArrowDown: at + 1, ArrowUp: at < 0 ? rows.length - 1 : at - 1, Home: 0, End: rows.length - 1 }[e.key];
    if (to !== undefined && rows.length) {
      e.preventDefault();
      rows[(to + rows.length) % rows.length].focus();
    } else if ((e.key === 'Enter' || e.key === ' ') && at >= 0) {
      e.preventDefault();
      rows[at].click();
    } else if (e.key === 'Tab') closePop();
  });
  popover(anchor, el, place);
  el.tabIndex = -1;
  el.style.outline = 'none';
  // キーボードで開いたときは最初の項目から。マウスのときは色を付けずに、矢印キーだけ受け取れるようにする
  const first = el.querySelector('.item:not(.off)');
  (byKeyboard && first ? first : el).focus();
}

let byKeyboard = false;
document.addEventListener('keydown', () => (byKeyboard = true), true);
document.addEventListener('mousedown', () => (byKeyboard = false), true);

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
  const back = document.activeElement;
  const scrim = h('div.scrim');
  scrim.append(content);
  layer.append(scrim);
  content.setAttribute('role', 'dialog');
  content.setAttribute('aria-modal', 'true');
  const head = content.querySelector('h1, h2, h3');
  if (head) content.setAttribute('aria-label', head.textContent);
  content.tabIndex = -1;
  content.style.outline = 'none';
  content.focus();
  const close = () => {
    scrim.remove();
    document.removeEventListener('keydown', key, true);
    if (back && back.isConnected) back.focus(); // 開く前にいた所へ戻す
    onClose && onClose();
  };
  const key = (e) => {
    if (e.key === 'Escape' && dismissable && !openPop && scrim === layer.lastElementChild) {
      e.preventDefault();
      close();
    }
    // Tab で窓の外（後ろの画面）へ出ない
    if (e.key === 'Tab' && !openPop && scrim === layer.lastElementChild) {
      const all = [...content.querySelectorAll('button, input, select, textarea, a[href], [tabindex="0"]')].filter((x) => !x.disabled && x.getClientRects().length);
      if (!all.length) return;
      const at = document.activeElement, first = all[0], last = all[all.length - 1];
      if (e.shiftKey ? at === first || at === content : at === last) {
        e.preventDefault();
        (e.shiftKey ? last : first).focus();
      } else if (!content.contains(at)) {
        e.preventDefault();
        first.focus();
      }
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
    // ボタンの上の Enter は、そのボタンを押す（「やめる」を選んでいるのに主なボタンが押されないように）
    if (e.key === 'Enter' && !e.isComposing && def && !e.target.matches('textarea, button')) {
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
  const el = h('div.line', h('div.lbl', label), ...right);
  // スイッチ・選ぶ欄・入力欄に、左の見出しを読み上げの名前として付ける
  const name = el.firstChild.textContent;
  if (name) for (const x of el.querySelectorAll('input, select, textarea, .stepper')) if (!x.hasAttribute('aria-label')) x.setAttribute('aria-label', name);
  return el;
}
function note(text) {
  return h('div.caption.note', text);
}
function section(title, rows, footNote) {
  return h('div.section', title ? h('div.head', title) : null, h('div.card', rows), footNote ? h('div.caption.foot-note', footNote) : null);
}
function stepper(value, min, max, step, onchange) {
  const set = (v) => onchange(Math.max(min, Math.min(max, v)));
  return h('span.stepper', { role: 'group' },
    h('button', { 'aria-label': L('減らす', 'Decrease'), onclick: () => set(value - step), disabled: value <= min }, '−'),
    h('button', { 'aria-label': L('増やす', 'Increase'), onclick: () => set(value + step), disabled: value >= max }, '+'));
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

// コードの色分け（軽いもの：コメント・文字列・数・よく使う言葉だけ）
const KEYWORDS = new Set(('as async await break case catch class const continue def default del do elif else enum export extends false fn for from func function if impl import in interface let loop match mod mut new nil None null package pass private protected pub public raise return self Self static struct super switch this throw true True False try type typeof use var void while with yield param foreach echo').split(' '));
function highlight(code, lang) {
  const l = (lang || '').toLowerCase();
  const hashComments = /^(py|python|sh|bash|zsh|ps1|powershell|pwsh|rb|ruby|yaml|yml|toml|r|perl|dockerfile|make|ini|conf)$/.test(l);
  const re = hashComments
    ? /(#[^\n]*)|("(?:[^"\\\n]|\\.)*"|'(?:[^'\\\n]|\\.)*')|(\b\d[\d_.]*\b)|([A-Za-z_][\w]*)/g
    : /(\/\/[^\n]*|\/\*[\s\S]*?\*\/|<!--[\s\S]*?-->)|("(?:[^"\\\n]|\\.)*"|'(?:[^'\\\n]|\\.)*'|`(?:[^`\\]|\\.)*`)|(\b\d[\d_.]*\b)|([A-Za-z_][\w]*)/g;
  let out = '', last = 0, m;
  while ((m = re.exec(code))) {
    out += esc(code.slice(last, m.index));
    const t = esc(m[0]);
    if (m[1]) out += `<span class="tk-c">${t}</span>`;
    else if (m[2]) out += `<span class="tk-s">${t}</span>`;
    else if (m[3]) out += `<span class="tk-n">${t}</span>`;
    else out += KEYWORDS.has(m[4]) ? `<span class="tk-k">${t}</span>` : t;
    last = re.lastIndex;
  }
  return out + esc(code.slice(last));
}

function codeBlock(code, lang) {
  const label = esc((lang || '').trim().split(/\s/)[0] || '');
  return `<div class="code"><div class="code-head"><span>${label}</span><button class="code-copy" data-copy>${esc(L('コピー', 'Copy'))}</button></div>` +
    `<pre><code>${highlight(code.replace(/\n$/, ''), label)}</code></pre></div>`;
}

/** 表の 1 行を升に分ける */
function cells(l) {
  return l.trim().replace(/^\|/, '').replace(/\|$/, '').split('|').map((c) => c.trim());
}

function mdBlock(p) {
  const lines = esc(p).split('\n');
  const out = [];
  for (let i = 0; i < lines.length; i++) {
    const l = lines[i];
    // 表：| a | b | の次に |---|---|
    if (/^\s*\|.*\|\s*$/.test(l) && i + 1 < lines.length && /^\s*\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)*\|?\s*$/.test(lines[i + 1])) {
      const head = cells(l);
      const align = cells(lines[i + 1]).map((c) => (/^:-+:$/.test(c) ? 'center' : /-:$/.test(c) ? 'right' : ''));
      let html = '<table><thead><tr>' + head.map((c, j) => `<th${align[j] ? ` style="text-align:${align[j]}"` : ''}>${inlineMd(c)}</th>`).join('') + '</tr></thead><tbody>';
      i += 2;
      while (i < lines.length && /^\s*\|.*\|\s*$/.test(lines[i])) {
        html += '<tr>' + cells(lines[i]).map((c, j) => `<td${align[j] ? ` style="text-align:${align[j]}"` : ''}>${inlineMd(c)}</td>`).join('') + '</tr>';
        i++;
      }
      i--;
      out.push(html + '</tbody></table>');
      continue;
    }
    let m;
    if ((m = l.match(/^(#{1,6})\s+(.*)$/))) out.push(`<h${Math.min(4, m[1].length)}>${inlineMd(m[2])}</h${Math.min(4, m[1].length)}>`);
    else if ((m = l.match(/^&gt;\s?(.*)$/))) out.push(`<blockquote>${inlineMd(m[1])}</blockquote>`);
    else if ((m = l.match(/^(\s*)[-*+]\s+\[( |x|X)\]\s+(.*)$/))) out.push(`${m[1]}<span class="li">${m[2] === ' ' ? '☐' : '☑'}</span> ${inlineMd(m[3])}`);
    else if ((m = l.match(/^(\s*)[-*+]\s+(.*)$/))) out.push(`${m[1]}<span class="li">•</span> ${inlineMd(m[2])}`);
    else if ((m = l.match(/^(\s*)(\d+)[.)]\s+(.*)$/))) out.push(`${m[1]}<span class="li num">${m[2]}.</span> ${inlineMd(m[3])}`);
    else if (/^\s*(-{3,}|\*{3,}|_{3,})\s*$/.test(l)) out.push('<hr>');
    else out.push(inlineMd(l));
  }
  return out.join('\n');
}

function markdown(text) {
  const out = [];
  // ```lang ～ ``` を取り出す（閉じていなければ最後までコード）
  const re = /^```([^\n]*)\n([\s\S]*?)(?:^```[ \t]*$|(?![\s\S]))/gm;
  const src = String(text);
  let last = 0, m;
  while ((m = re.exec(src))) {
    out.push(mdBlock(src.slice(last, m.index)));
    out.push(codeBlock(m[2], m[1]));
    last = re.lastIndex;
    if (m[0].length === 0) re.lastIndex++;
  }
  out.push(mdBlock(src.slice(last)));
  // 箱の前後の余分な改行を詰める
  return out.join('').replace(/\n?(<div class="code">|<table>|<hr>)/g, '$1').replace(/(<\/div><\/div>|<\/table>|<hr>)\n?/g, '$1').replace(/(<\/pre><\/div>)\n?/g, '$1');
}

function mdEl(text, cls = '') {
  const el = h('div.md' + cls);
  el.innerHTML = markdown(text);
  el.addEventListener('click', (e) => {
    const a = e.target.closest('a[data-href]');
    if (a) invoke('open_link', { url: a.dataset.href });
    const b = e.target.closest('[data-copy]');
    if (b) {
      const code = b.closest('.code').querySelector('code').textContent;
      invoke('copy_text', { text: code });
      b.textContent = L('コピーしました', 'Copied');
      setTimeout(() => (b.textContent = L('コピー', 'Copy')), 1200);
    }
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
