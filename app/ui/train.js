// 「学習」画面。材料 → 点検 → 学習 → 見くらべ → 使う

const learn = { base: '', name: '', strength: 'normal', tokens: 512, questions: '', problem: null, open: null, samples: [] };
let trainKey = '';

function setLearn(change) {
  Object.assign(learn, change);
  trainKey = '';
  renderTrain();
}

/** 始められない理由。始められるなら null */
function whyNotTrain() {
  const t = S.training, b = t.bases.find((m) => m.name === learn.base);
  if (!b) return L('元にするモデルを選んでください。', 'Choose a base model.');
  if (t.count < t.min) return L(`例が ${t.min} 個以上要ります（いま ${t.count} 個）。よく覚えさせるには 50 個以上がおすすめです。`, `At least ${t.min} examples are needed (now ${t.count}). 50 or more work best.`);
  if (t.count > t.max) return L(`例は ${t.max} 個までです。`, `Up to ${t.max} examples can be used.`);
  if (!/^[\p{L}\p{N}][\p{L}\p{N} _-]*$/u.test(learn.name.trim()) || [...learn.name.trim()].length > 40) return L('名前を付けてください（文字・数字・空白・-・_）。', 'Enter a name (letters, numbers, spaces, - and _).');
  if (t.made.some((m) => m.base === learn.base && m.name === learn.name.trim())) return L('同じ名前のものがあります。', 'That name is already used.');
  if (needGB(b) > t.budgetGB) return L('この PC のメモリでは足りません。小さいモデルか、短い長さを選んでください。', 'This PC does not have enough memory. Choose a smaller model or a shorter length.');
  return null;
}
const needGB = (b) => b.need[S.training.tokenChoices.indexOf(learn.tokens)];

function startTrain() {
  if (whyNotTrain()) return;
  learn.problem = null;
  invoke('train_start', { form: { base: learn.base, name: learn.name, strength: learn.strength, maxTokens: learn.tokens, questions: learn.questions } })
    .then(() => setLearn({ name: '' }), (e) => setLearn({ problem: String(e) }));
}

async function pickExamples() {
  const r = await T.dialog.open({ directory: false, multiple: true, title: L('例のファイルを選んでください', 'Choose example files'), filters: [{ name: 'JSONL', extensions: ['jsonl', 'json', 'txt'] }] });
  if (r) invoke('train_add_files', { files: [].concat(r) });
}

function pickChats() {
  const chosen = new Set();
  let close;
  const go = h('button.btn.primary', { disabled: true, onclick: () => { invoke('train_add_chats', { ids: [...chosen] }); close(); } }, L('使う', 'Use'));
  const rows = S.conversations.filter((c) => c.mode === 'chat').map((c) => h('label.line',
    h('input', { type: 'checkbox', onchange: (e) => { e.target.checked ? chosen.add(c.id) : chosen.delete(c.id); go.disabled = !chosen.size; } }), h('span', c.title)));
  close = sheet(h('div.sheet.picker',
    h('h2', L('学習に使う会話', 'Chats to learn from')),
    h('p.secondary', L('選んだ会話の AI の答えを、手本として使います。良い答えの会話だけを選んでください。', "The AI's answers in these chats become the examples, so pick only chats with good answers.")),
    h('div.picker-list', rows.length ? rows : h('div.caption', L('会話がありません。', 'No chats yet.'))),
    h('div.create-row', h('span.spacer'), h('button.btn', { onclick: () => close() }, L('やめる', 'Cancel')), go)));
}

function renderTrain() {
  if (page !== 'train' || !S) return;
  const t = S.training;
  if (!t.bases.some((b) => b.name === learn.base)) learn.base = (t.bases.filter((b) => needGB(b) <= t.budgetGB).sort((a, b) => needGB(a) - needGB(b))[0] || { name: '' }).name;
  const { done, total, ...rest } = t;
  const key = JSON.stringify([LANG, rest, learn.base, learn.strength, learn.tokens, learn.problem, learn.open, learn.samples]);
  if (key !== trainKey) {
    trainKey = key;
    const box = $('train'), at = box.scrollTop;
    const typing = box.contains(document.activeElement) && document.activeElement.dataset.keep;
    const caret = typing ? [document.activeElement.selectionStart, document.activeElement.selectionEnd] : null;
    box.replaceChildren(h('div.create-in',
      h('h1', L('学習', 'Training')),
      h('p.secondary', L('答え方の例を渡すと、話し方・答え方をモデルに覚えさせられます。元のモデルは変えず、小さな追加分として保存します。材料も結果も、この PC の外へは送りません。事実や資料の中身を答えさせたいときは、学習よりも設定の「資料」が向いています。',
        'Give examples of how to answer, and the model learns that style. The original model stays unchanged; the result is saved as a small add-on. Nothing leaves this PC. To answer from facts or documents, use Settings → Library instead.')),
      !t.helper ? h('div.make-card', L('学習のための部品が、このアプリに入っていません。', 'The training part is missing from this app.')) : [
        t.stage || t.points.length || t.finished ? trainRunning(t) : null,
        t.stage ? null : [t.unfinished ? trainPending(t) : null, trainMaterial(t), trainSettings(t)],
      ],
      t.made.length ? trainMade(t) : null));
    box.scrollTop = at;
    const back = typing && box.querySelector(`[data-keep="${typing}"]`);
    if (back) {
      back.focus();
      back.setSelectionRange(...caret);
    }
  }
  refreshTrain();
}

/** 打っている途中・学習の途中でも変わるところだけを直す */
function refreshTrain() {
  const box = $('train'), t = S.training;
  const go = box.querySelector('[data-go]'), why = box.querySelector('[data-why]'), now = box.querySelector('[data-now]');
  const w = go && whyNotTrain();
  if (go) go.disabled = !!w;
  if (why) why.textContent = w || '';
  if (now) {
    const text = t.stage === 'training' ? L(`学習しています　${t.done} / ${t.total}`, `Training  ${t.done} / ${t.total}`)
      : t.stage === 'loading' ? L('モデルを読み込んでいます…', 'Loading the model…')
      : t.stage === 'finishing' ? L('前と後の答えを見くらべています…', 'Comparing answers…')
      : L('メモリの空きと順番を待っています…', 'Waiting for memory and its turn…');
    now.replaceChildren(t.stage === 'training' ? h('div.progress', h('div', { style: { width: (t.done / t.total) * 100 + '%' } })) : h('div.spinner'), h('span.digits', text));
  }
}

const trainWarn = (s) => h('div.problem.selectable', icon('warning'), s);

function trainMaterial(t) {
  return h('div.make-card', h('h2', L('材料', 'Examples')),
    h('div.create-row', h('button.btn', { onclick: pickExamples }, L('ファイルを足す…', 'Add File…')), h('button.btn', { onclick: pickChats }, L('会話から選ぶ…', 'Choose Chats…')), h('span.spacer'),
      t.count ? h('button.btn', { onclick: () => invoke('train_clear') }, L('空にする', 'Clear')) : null),
    t.count ? [
      h('div', h('b.digits', L(`${t.count} 個の例`, `${t.count} examples`)), t.sources.map((s) => h('div.caption', s))),
      t.duplicates ? h('div.caption', L(`同じ例を ${t.duplicates} 個外しました。`, `${t.duplicates} duplicates were removed.`)) : null,
      t.personal ? trainWarn(L(`メールや電話番号らしいものが ${t.personal} 個の例に入っています。覚えたモデルが、そのまま口にすることがあります。`, `${t.personal} examples seem to contain email addresses or phone numbers. The trained model may repeat them.`)) : null,
    ] : h('div.caption.selectable', L('ファイルは JSONL（1 行に 1 つの例）です。例：', 'Files are JSONL, one example per line. For example:'), h('br'), h('code', '{"prompt":"おすすめの本は？","completion":"歴史の本が面白いでござる。"}')),
    t.problem ? trainWarn(t.problem) : null);
}

function trainSettings(t) {
  const row = (label, control) => h('label.train-row', h('span', label), control);
  const text = (keep, el) => { el.dataset.keep = keep; return el; };
  const name = text('name', h('input', { type: 'text', value: learn.name, maxLength: 40, placeholder: L('例：武士の口調', 'e.g. friendly-tone'), oninput: () => { learn.name = name.value; refreshTrain(); } }));
  const ask = text('ask', h('textarea', { rows: 2, value: learn.questions, placeholder: L('1 行に 1 つ、3 つまで（空なら材料から選びます）', 'One per line, up to 3 (chosen from your examples if empty)'), oninput: () => (learn.questions = ask.value) }));
  const b = t.bases.find((m) => m.name === learn.base);
  return h('div.make-card', h('h2', L('学習のしかた', 'How to train')),
    row(L('元のモデル', 'Base model'), select(learn.base, [['', L('選んでください', 'Choose')], ...t.bases.map((m) => [m.name, m.name + (needGB(m) > t.budgetGB ? L('（メモリ不足）', ' (not enough memory)') : '')])], (v) => setLearn({ base: v }))),
    row(L('名前', 'Name'), name),
    row(L('覚えさせる強さ', 'Strength'), select(learn.strength, [['light', L('軽く', 'Light')], ['normal', L('ふつう', 'Normal')], ['strong', L('強く', 'Strong')]], (v) => setLearn({ strength: v }))),
    row(L('1 つの例の長さ', 'Length of each example'), select(String(learn.tokens), t.tokenChoices.map((n) => [String(n), L(`${n} 字句まで`, `Up to ${n} tokens`)]), (v) => setLearn({ tokens: +v }))),
    row(L('見くらべる質問', 'Questions to compare'), ask),
    h('div.caption', L('これより長い例は使いません。長くするほどメモリが要ります。', 'Longer examples are skipped. Longer lengths need more memory.'),
      b ? ' ' + L(`メモリの見込みは約 ${Math.ceil(needGB(b))} GB です。学習中は、会話の返事は待ちます。`, `It needs about ${Math.ceil(needGB(b))} GB of memory. Chats wait while training runs.`) : ''),
    h('div.create-row', h('span.caption', { 'data-why': '1' }), h('span.spacer'), h('button.btn.primary', { 'data-go': '1', onclick: startTrain }, L('学習を始める', 'Start Training'))),
    learn.problem ? trainWarn(learn.problem) : null);
}

function trainPending(t) {
  return h('div.make-card', h('h2', L(`途中で止まった学習があります：${t.unfinished}`, `Unfinished training: ${t.unfinished}`)),
    h('div.create-row', h('button.btn.primary', { onclick: () => invoke('train_resume') }, L('続きから', 'Continue')), h('button.btn', { onclick: () => invoke('train_discard') }, L('捨てる', 'Discard'))));
}

function trainRunning(t) {
  return h('div.make-card',
    t.stage ? [h('div.making', { 'data-now': '1' }), h('div.create-row', h('span.caption', L('中止しても、あとで続きから始められます。', 'If you stop, you can continue later.')), h('span.spacer'), h('button.btn', { onclick: () => invoke('train_stop') }, L('中止', 'Stop')))]
      : t.finished ? h('b', L(`できました。モデルの一覧に「${t.finished}」が入りました。`, `Done. “${t.finished}” is now in your models.`)) : null,
    t.points.length > 1 ? [trainChart(t.points), h('div.caption', L('下がるほど、例に近い答え方になっています。使っていない例の線が上がり続けたら、覚えすぎなので自動で止め、いちばん良かったところを残します。', 'Lower means closer to your examples. If the held-out line keeps rising, training stops by itself and keeps the best point.'))] : null,
    t.compared.map(trainCompared));
}

/** 外れ具合の線。実線は学んだ例、点線は学習に使っていない例 */
function trainChart(points) {
  const W = 600, H = 130, all = points.flatMap((p) => [p.loss, p.check]).filter((v) => v != null);
  const lo = Math.min(...all), hi = Math.max(...all), a = points[0].step, z = points[points.length - 1].step;
  const at = (p, v) => `${(((p.step - a) / (z - a || 1)) * (W - 8) + 4).toFixed(1)},${((1 - (v - lo) / (hi - lo || 1)) * (H - 12) + 6).toFixed(1)}`;
  const ns = 'http://www.w3.org/2000/svg', svg = document.createElementNS(ns, 'svg');
  svg.setAttribute('viewBox', `0 0 ${W} ${H}`);
  svg.setAttribute('role', 'img');
  svg.setAttribute('aria-label', L('外れ具合の変化', 'Error over time'));
  svg.classList.add('train-chart');
  for (const [k, cls] of [['loss', 'a'], ['check', 'b']]) {
    const line = document.createElementNS(ns, 'polyline');
    line.setAttribute('points', points.filter((p) => p[k] != null).map((p) => at(p, p[k])).join(' '));
    line.classList.add(cls);
    svg.append(line);
  }
  return h('div', svg, h('div.caption', '━ ' + L('学習した例', 'Trained examples') + '　┅ ' + L('学習に使っていない例', 'Held-out examples')));
}

function trainCompared(c) {
  const side = (label, s) => h('div', h('div.caption', label), h('div.selectable', s));
  return h('div', h('b', c.question), h('div.train-two', side(L('学習前', 'Before'), c.before), side(L('学習後', 'After'), c.after)));
}

function trainMade(t) {
  const show = async (m) => setLearn(learn.open === m.model ? { open: null, samples: [] } : { open: m.model, samples: await invoke('train_samples', { model: m.model }) });
  return h('div.make-card', h('h2', L('覚えさせたもの', 'Trained')), t.made.map((m) => h('div',
    h('div.create-row', h('div', h('b', m.name), h('div.caption', `${m.base} · ${L(`${m.examples} 例`, `${m.examples} examples`)} · ${new Date(m.created).toLocaleDateString()}`)), h('span.spacer'),
      h('button.btn', { onclick: () => show(m) }, L('見くらべ', 'Compare')),
      m.ready ? h('button.btn', { disabled: !!t.stage, onclick: () => { goto('chat'); invoke('load_model', { name: m.model }); } }, L('使う', 'Use')) : h('span.caption.c-pink', L('元のモデルがありません', 'The base model is missing or changed')),
      h('button.link-btn', { title: L('ごみ箱に入れる', 'Move to Recycle Bin'), onclick: () => invoke('train_delete', { model: m.model }) }, icon('trash'))),
    learn.open === m.model ? learn.samples.map(trainCompared) : null)));
}
