// 「画像・動画をつくる」画面。上に頼み、下に作ったもの

let page = 'chat'; // 'chat' | 'create' | 'train'
const make = { video: false, prompt: '', image: '1024x1024', clip: '832x480', count: 1, seconds: 2, seed: '', source: null, style: '', strength: '1', problem: null };

function goto(p) {
  if (page === p) return;
  page = p;
  for (const id of ['create', 'train']) $(id).hidden = p !== id;
  for (const id of ['toolbar', 'scroll', 'bottom']) $(id).hidden = p !== 'chat';
  if (p === 'train') {
    trainKey = '';
    renderTrain();
  }
  if (p === 'create') {
    createKey = '';
    renderCreate();
    const t = $('create').querySelector('textarea');
    if (t) t.focus();
  }
  listKey = '';
  renderSidebar();
}

// MARK: 作ったものの中身（アプリから受け取り、使い終わるまで持っておく）

const loadMedia = async (file) => URL.createObjectURL(new Blob([await invoke('media_file', { file })], { type: isClip(file) ? 'video/mp4' : 'image/png' }));
const blobs = new Map(); // 会話に見せているもの（描き直しても読み直さない）
function chatMedia(file, alt) {
  if (!blobs.has(file)) blobs.set(file, loadMedia(file));
  return mediaEl(file, alt, blobs.get(file));
}
const isClip = (file) => file.endsWith('.mp4');

/** 大きいまま見せる要素 */
function mediaEl(file, alt, url) {
  const el = isClip(file) ? h('video', { controls: true, loop: true, muted: true, playsInline: true }) : h('img', { alt: alt || '' });
  url.then((u) => (el.src = u), () => el.replaceWith(h('div.caption', L('ファイルが見つかりません', 'The file is missing'))));
  return el;
}

/** 小さく描いた絵にする（大きいまま並べるとメモリを使うため）。見えたときに読む */
const seen = new IntersectionObserver((list) => {
  for (const e of list) {
    if (!e.isIntersecting) continue;
    seen.unobserve(e.target);
    drawThumb(e.target);
  }
}, { rootMargin: '300px' });

async function drawThumb(canvas) {
  const file = canvas.dataset.file;
  let url;
  try {
    url = await loadMedia(file);
    const el = document.createElement(isClip(file) ? 'video' : 'img');
    if (isClip(file)) {
      el.muted = true;
      el.preload = 'auto';
      await new Promise((ok, no) => { el.onloadeddata = ok; el.onerror = no; el.src = url; });
    } else {
      el.src = url;
      await el.decode();
    }
    const w = el.videoWidth || el.naturalWidth, t = el.videoHeight || el.naturalHeight;
    const side = 400, k = Math.max(side / w, side / t);
    canvas.width = canvas.height = side;
    canvas.getContext('2d').drawImage(el, (side - w * k) / 2, (side - t * k) / 2, w * k, t * k);
  } catch {
    canvas.classList.add('missing');
  }
  if (url) URL.revokeObjectURL(url);
}

// MARK: 描く

/** 動画にかかる時間の目安（秒）。M6 の Mac で測った 1 回の計算の時間から出す（アプリの Mac 版と同じ式） */
function clipSeconds() {
  const [w, t] = make.clip.split('x').map(Number);
  const n = (w / 32) * (t / 32) * ((make.seconds * 24) / 4 + 1);
  return 24 + 3 * (8 + 1.15e-3 * n + 1.65e-7 * n * n);
}

const seedOK = () => make.seed === '' || (/^\d{1,10}$/.test(make.seed) && +make.seed <= 2147483647);
const canMake = () => !S.making && seedOK() && make.prompt.trim() !== '' && make.prompt.length <= 8000;

function startMake() {
  if (!canMake()) return;
  const [width, height] = (make.video ? make.clip : make.image).split('x').map(Number);
  make.problem = null;
  const form = { video: make.video, prompt: make.prompt, width, height, count: make.count, seconds: make.seconds, seed: make.seed === '' ? null : +make.seed, source: make.source,
    style: !make.video && S.create.styles.includes(make.style) ? make.style : null, strength: +make.strength };
  invoke('create_media', { form }).catch((e) => {
    make.problem = String(e);
    renderCreate();
  });
}

async function pickSource() {
  const r = await T.dialog.open({ directory: false, multiple: false, title: L('元の画像を選んでください', 'Choose a source image'), filters: [{ name: L('画像', 'Images'), extensions: ['png', 'jpg', 'jpeg'] }] });
  if (typeof r === 'string') setMake({ source: r });
}

async function addStyle() {
  const folder = await T.dialog.open({ directory: true, multiple: false, title: L('Mac 版で覚えさせた絵柄のフォルダを選んでください', 'Choose a style folder made with the Mac version') });
  if (typeof folder !== 'string') return;
  make.problem = null;
  invoke('add_style', { folder }).catch((e) => { make.problem = String(e); renderCreate(); });
}

function styleRow() {
  const known = S.create.styles.includes(make.style);
  const pick = select(known ? make.style : '', [['', L('絵柄なし', 'No style')], ...S.create.styles.map((s) => [s, s])], (v) => setMake({ style: v }));
  pick.setAttribute('aria-label', L('絵柄', 'Style'));
  const power = known && select(make.strength, [['0.6', L('弱め', 'Weaker')], ['0.8', L('少し弱め', 'Slightly weaker')], ['1', L('学習したまま', 'As trained')], ['1.2', L('少し強め', 'Slightly stronger')]], (v) => setMake({ strength: v }));
  if (power) power.setAttribute('aria-label', L('絵柄の強さ', 'Style strength'));
  return h('div.create-row', S.create.styles.length ? pick : null, power || null,
    h('button.btn', { onclick: addStyle, title: L('Mac 版の「学習」で覚えさせた絵柄のフォルダを取り込みます。', 'Imports a style folder made in Training on the Mac version.') }, L('絵柄を取り込む…', 'Import Style…')),
    known ? h('button.btn', { onclick: () => { const name = make.style; setMake({ style: '' }); invoke('delete_style', { name }); } }, L('この絵柄を消す', 'Delete This Style')) : null);
}

function setMake(change) {
  Object.assign(make, change);
  createKey = '';
  renderCreate();
}

let createKey = '';
function renderCreate() {
  if (page !== 'create' || !S) return;
  const model = S.create.models.find((m) => m.kind === (make.video ? 'video' : 'image'));
  const ready = S.create.installed.includes(model.id);
  const key = JSON.stringify([LANG, ready, S.create.helper, make.video, make.image, make.clip, make.count, make.seconds, make.source, make.style, make.strength, S.create.styles, !!S.making, ready ? null : S.download, S.items.map((i) => i.file)]);
  if (key !== createKey) {
    createKey = key;
    const box = $('create');
    const at = box.scrollTop;
    const typing = box.contains(document.activeElement) && document.activeElement.dataset.keep;
    const caret = typing ? [document.activeElement.selectionStart, document.activeElement.selectionEnd] : null;
    const tab = (video, label) => h('button' + (make.video === video ? '.on' : ''), { disabled: !!S.making, 'aria-pressed': String(make.video === video), onclick: () => setMake({ video }) }, label);
    box.replaceChildren(h('div.create-in',
      h('h1', L('画像・動画をつくる', 'Create')),
      h('div.make-tabs', tab(false, L('画像', 'Image')), tab(true, L('動画', 'Video'))),
      !S.create.helper ? h('div.make-card', L('つくるための部品が、このアプリに入っていません。', 'The part that makes images is missing from this app.')) : ready ? createForm() : createDownload(model),
      S.items.length ? h('div.gallery', S.items.map(tile)) : null));
    box.scrollTop = at;
    const back = typing && box.querySelector(`[data-keep="${typing}"]`);
    if (back) {
      back.focus();
      back.setSelectionRange(...caret);
    }
  }
  refreshMake();
}

/** 打っている途中でも変わるところだけを直す */
function refreshMake() {
  const box = $('create');
  const go = box.querySelector('[data-go]');
  if (go) go.disabled = !canMake();
  const slot = box.querySelector('[data-progress]');
  if (!slot) return;
  const m = S.making;
  const text = !m ? null
    : m.stage === 'drawing' ? L(`描いています　${m.done} / ${m.total}`, `Drawing  ${m.done} / ${m.total}`)
    : m.stage === 'finishing' ? L('仕上げています…', 'Finishing…')
    : m.stage === 'preparing' ? L('準備しています…', 'Preparing…')
    : L('メモリの空きと順番を待っています…', 'Waiting for memory and its turn…');
  const problem = !seedOK() ? L('種は 0 から 2147483647 までの数です。', 'The seed must be a number from 0 to 2147483647.') : !m && (make.problem || S.createError);
  slot.replaceChildren(
    text && h('div.making', m.stage === 'drawing' ? h('div.progress', h('div', { style: { width: (m.done / m.total) * 100 + '%' } })) : h('div.spinner'), h('span.digits', text)),
    problem && h('div.problem.selectable', icon('warning'), problem));
}

function createForm() {
  const field = h('textarea', { rows: 3, value: make.prompt, spellcheck: false, 'data-keep': 'prompt', maxLength: 8000,
    placeholder: make.video ? L('どんな動画をつくりますか？（英語の方が正確です）', 'Describe the video: subject, movement, place') : L('どんな画像をつくりますか？', 'What would you like to create?'),
    'aria-label': L('つくりたいもの', 'Description'),
    oninput: () => { make.prompt = field.value; refreshMake(); },
    onkeydown: (e) => { if (e.key === 'Enter' && e.ctrlKey && !e.isComposing) { e.preventDefault(); startMake(); } } });
  const seed = h('input', { type: 'text', inputMode: 'numeric', value: make.seed, placeholder: L('種（自動）', 'Seed (auto)'), 'data-keep': 'seed', 'aria-label': L('種', 'Seed'),
    title: L('同じ種と同じ文なら、同じものになります。', 'The same seed and prompt make the same result.'), style: { width: '110px' },
    oninput: () => { make.seed = seed.value.trim(); refreshMake(); } });
  const size = make.video
    ? select(make.clip, [['832x480', L('横長', 'Landscape')], ['480x832', L('縦長', 'Portrait')], ['1280x704', L('横長・大きめ', 'Landscape, larger')], ['704x1280', L('縦長・大きめ', 'Portrait, larger')]], (v) => setMake({ clip: v }))
    : select(make.image, [['1024x1024', L('正方形', 'Square')], ['1152x896', L('横長', 'Landscape')], ['896x1152', L('縦長', 'Portrait')], ['512x512', L('小さい・速い', 'Small, faster')]], (v) => setMake({ image: v }));
  size.setAttribute('aria-label', L('大きさ', 'Size'));
  const number = make.video
    ? select(String(make.seconds), [1, 2, 3, 4, 5].map((n) => [String(n), L(`${n} 秒`, `${n} s`)]), (v) => setMake({ seconds: +v }))
    : select(String(make.count), [1, 2, 3, 4].map((n) => [String(n), L(`${n} 枚`, n === 1 ? '1 image' : `${n} images`)]), (v) => setMake({ count: +v }));
  number.setAttribute('aria-label', make.video ? L('長さ', 'Length') : L('枚数', 'Number of images'));
  const minutes = Math.max(1, Math.round(clipSeconds() / 60));
  return h('div.make-card', field,
    make.source ? h('div.chips-row', h('span.chip', { title: make.source }, icon('photo'), h('span', make.source.split(/[\\/]/).pop()),
      h('button.chip-x', { title: L('元の画像を外す', 'Remove source image'), onclick: () => setMake({ source: null }) }, icon('xcircle')))) : null,
    h('div.create-row', size, number, seed,
      h('button.btn', { onclick: pickSource, title: make.video ? L('この画像から始まる動画にします。形がちがえば、真ん中を使います。', 'Starts the video from this image. If the shape differs, the center is used.') : L('この画像を、文のとおりに変えます。', 'Changes this image as you describe.') }, icon('photo'), ' ', L('元の画像…', 'Source Image…')),
      h('span.spacer'),
      S.making ? h('button.btn', { onclick: () => invoke('stop_create') }, L('中止', 'Cancel'))
        : h('button.btn.primary', { 'data-go': '1', title: 'Ctrl+Enter', onclick: startMake }, L('つくる', 'Create'))),
    make.video ? null : styleRow(),
    make.video ? h('div.caption', L(`音のない短い動画です。M6 の Mac では、この設定で約 ${minutes} 分でした。この PC でかかる時間は、GPU によって大きく変わります。その間、会話の返事は待ちます。`,
      `A short clip without sound. An M6 Mac took about ${minutes} min with these settings; the time on this PC depends greatly on its GPU. Chats wait until it finishes.`)) : null,
    h('div', { 'data-progress': '1' }));
}

function createDownload(m) {
  const d = S.download;
  return h('div.make-card',
    h('h2', make.video ? L('動画のモデルを入れる', 'Get a video model') : L('画像のモデルを入れる', 'Get an image model')),
    h('p.secondary', L(`画像も動画も、この PC の中だけでつくります。初めに ${m.id}（${m.gb.toFixed(1)} GB・${m.license}）をダウンロードします。止めても、続きから取れます。`,
      `Images and videos are made entirely on this PC. First, download ${m.id} (${m.gb.toFixed(1)} GB, ${m.license}). If it stops, it continues where it left off.`)),
    d ? h('div.create-row', h('span', d.model), h('div.progress', h('div', { style: { width: d.progress * 100 + '%' } })), h('span.digits.secondary', Math.round(d.progress * 100) + '%'), h('button.btn', { onclick: () => invoke('cancel_download') }, L('中止', 'Cancel')))
      : h('div', h('button.btn.primary', { onclick: () => invoke('start_download', { repo: m.id }) }, L('ダウンロード', 'Download'))));
}

// MARK: 作ったもの

function mediaMenu(i) {
  const from = async (video) => {
    const source = await invoke('media_source', { file: i.file });
    setMake({ video, source, ...(video ? { clip: i.height > i.width ? '480x832' : '832x480' } : {}) });
  };
  return [
    { label: L('エクスプローラーで見る', 'Show in File Explorer'), run: () => invoke('reveal_media', { file: i.file }) },
    '-',
    { label: L('同じ設定を使う', 'Use These Settings'), run: () => {
      const size = `${i.width}x${i.height}`;
      setMake(i.seconds ? { video: true, prompt: i.prompt, seed: String(i.seed), seconds: i.seconds, clip: size } : { video: false, prompt: i.prompt, seed: String(i.seed), count: 1, style: i.style || '', image: ['1024x1024', '1152x896', '896x1152', '512x512'].includes(size) ? size : make.image });
      const f = $('create').querySelector('textarea');
      if (f) f.value = make.prompt;
    } },
    ...(i.seconds ? [] : [{ label: L('これを元にする', 'Use as Source'), run: () => from(false) }, { label: L('これを動かす', 'Animate This'), run: () => from(true) }]),
    '-',
    { label: L('ごみ箱に入れる', 'Move to Recycle Bin'), danger: true, run: () => invoke('delete_media', { file: i.file }) },
  ];
}

const thumbs = new Map(); // 描いた絵を使い回す（一覧を描き直すたびに読み直さない）
function tile(i) {
  let c = thumbs.get(i.file);
  if (!c) {
    c = h('canvas', { 'data-file': i.file, 'aria-hidden': 'true' });
    thumbs.set(i.file, c);
    seen.observe(c);
  }
  return h('button.tile', { title: i.prompt, 'aria-label': i.prompt, onclick: () => openMedia(i), oncontextmenu: (e) => contextMenu(e, mediaMenu(i)) }, c, i.seconds ? h('span.play', '▶') : null);
}

function openMedia(i) {
  let close;
  const url = loadMedia(i.file);
  const more = h('button.btn', { onclick: () => menu(more, mediaMenu(i).map((x) => (x.run ? { ...x, run: () => { close(); x.run(); } } : x))) }, L('操作', 'Actions'), ' ', icon('chevron-down', 'sm'));
  const box = h('div.sheet.viewer',
    h('div.stage', mediaEl(i.file, i.prompt, url)),
    h('p.selectable', i.prompt),
    h('div.create-row', h('span.caption.selectable', `${i.width} × ${i.height} · ${L('種', 'seed')} ${i.seed} · ${i.model}${i.style ? ' · ' + i.style : ''}`), h('span.spacer'), more, h('button.btn.primary', { onclick: () => close() }, L('閉じる', 'Close'))));
  close = sheet(box, { onClose: () => url.then((u) => URL.revokeObjectURL(u), () => {}) });
}
