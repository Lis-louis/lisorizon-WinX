// 本画面：左の欄・上の帯・会話・入力欄。アプリから届く様子（state）と会話の知らせ（conv）で描き直す

let S = null; // アプリの様子
let C = null; // いまの会話
const $ = (id) => document.getElementById(id);
const input = $('input');

// MARK: 届いたもの

function onState(s) {
  const first = !S;
  S = s;
  LANG = s.lang;
  if (first) staticTexts();
  render();
  if (s.error && !shownError) showError(s.error);
  if (s.newKey && !shownKey) showNewKey(s.newKey);
  if (window.refreshSheets) refreshSheets();
}

function onConv(e) {
  if (e.type === 'replace') {
    const changed = !C || C.id !== e.conversation.id;
    C = e.conversation;
    renderMessages(true);
    renderHeader();
    if (changed) input.focus();
    return;
  }
  if (!C || e.id !== C.id) return;
  if (e.type === 'append') {
    C.messages.push(e.message);
    if (!C.title && e.message.role === 'user') C.title = (e.message.text || '').split('\n')[0].slice(0, 60);
    renderMessages(false);
    renderHeader();
  } else if (e.type === 'delta') {
    const last = C.messages[C.messages.length - 1];
    if (!last) return;
    last.text += e.text;
    last.thinking += e.thinking;
    updateLast();
  } else if (e.type === 'toolCalls') {
    const last = C.messages[C.messages.length - 1];
    if (last) last.toolCalls = e.calls;
    updateLast();
  }
}

// MARK: 描く

function staticTexts() {
  document.documentElement.lang = LANG;
  $('search').placeholder = L('会話を探す', 'Search');
  $('search').setAttribute('aria-label', L('会話を探す', 'Search'));
  input.setAttribute('aria-label', L('メッセージ', 'Message'));
  $('list').setAttribute('aria-label', L('会話の一覧', 'Chats'));
  document.querySelectorAll('svg.i').forEach((s) => s.setAttribute('aria-hidden', 'true'));
  $('new-chat').title = L('新しい会話（Ctrl+N）', 'New chat (Ctrl+N)');
  $('new-menu').title = L('新しい作業も選べます', 'Also start a work session');
  $('attach').title = L('ファイルを添える（文・PDF・画像）', 'Attach files (text, PDF, images)');
  $('mic').title = L('声で入力（Windows の音声入力。Win+H でも使えます）', 'Voice typing (Windows voice typing; Win+H also works)');
  $('options').title = L('この会話の設定', 'Options for this conversation');
  $('nav-create').querySelector('span').textContent = L('画像・動画をつくる', 'Create');
  $('nav-train').querySelector('span').textContent = L('学習', 'Training');
  $('model-menu').title = L('会話で使うモデル', 'The model for this chat');
}

function render() {
  refreshActions();
  renderSidebar();
  renderFooter();
  renderHeader();
  renderToolbar();
  renderWelcome();
  renderStatus();
  renderApproval();
  renderComposer();
  renderCreate();
  renderTrain();
}

const isWork = () => C && C.mode === 'work';

function groups(list) {
  const now = new Date();
  const today = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
  const day = 86400000;
  const out = [[L('今日', 'Today'), []], [L('昨日', 'Yesterday'), []], [L('過去 7 日間', 'Previous 7 Days'), []], [L('それ以前', 'Older'), []]];
  for (const c of list) {
    const t = new Date(c.updated).getTime();
    out[t >= today ? 0 : t >= today - day ? 1 : t >= today - 7 * day ? 2 : 3][1].push(c);
  }
  return out.filter((g) => g[1].length);
}

let listKey = '';
function renderSidebar() {
  const key = JSON.stringify([S.conversations, C && C.id, S.generating, S.query, LANG, S.project, S.config.projects, page]);
  if (key === listKey) return;
  listKey = key;
  const list = $('list');
  list.classList.toggle('disabled', S.generating);
  list.inert = S.generating;
  $('nav-create').classList.toggle('on', page === 'create');
  $('nav-train').classList.toggle('on', page === 'train');
  const held = list.contains(document.activeElement) && document.activeElement.getAttribute('data-id');
  list.replaceChildren();
  const projects = S.config.projects || [];
  const current = S.project && projects.find((p) => p.id === S.project);
  if (current) {
    list.append(h('div.project-bar',
      h('button.link-btn', { title: L('すべての会話に戻る', 'Back to all chats'), onclick: () => invoke('select_project', { id: null }) }, icon('chevron-right', 'back')),
      h('span.name', current.name),
      h('button.link-btn', { title: L('プロジェクトを直す', 'Edit project'), onclick: () => projectDialog(current) }, icon('pencil'))));
  } else {
    list.append(h('div.group.with-btn', L('プロジェクト', 'Projects'), h('button.link-btn', { title: L('新しいプロジェクト', 'New project'), onclick: () => projectDialog(null) }, icon('plus'))));
    for (const p of projects) {
      list.append(pressable(h('div.row', { 'data-id': p.id, onclick: () => invoke('select_project', { id: p.id }), oncontextmenu: (e) => contextMenu(e, [
        { label: L('直す…', 'Edit…'), run: () => projectDialog(p) },
        '-',
        { label: L('消す（会話は残ります）', 'Delete (chats are kept)'), danger: true, run: () => invoke('delete_project', { id: p.id }) },
      ]) }, icon('stack'), h('span', p.name))));
    }
  }
  if (!S.conversations.length) {
    list.append(h('div.empty', S.query ? L('見つかりませんでした', 'No Results') : L('会話はまだありません', 'No Chats Yet')));
  }
  for (const [title, rows] of groups(S.conversations)) {
    list.append(h('div.group', title));
    for (const c of rows) {
      const row = h(
        'div.row' + (page === 'chat' && C && c.id === C.id ? '.on' : ''),
        { 'data-id': c.id, onclick: () => { goto('chat'); invoke('open_conversation', { id: c.id }); }, oncontextmenu: (e) => contextMenu(e, [
          { label: L('名前を変える…', 'Rename…'), run: () => rename(c) },
          { label: L('Markdown で書き出す…', 'Export as Markdown…'), run: () => exportChat(c.id, c.title) },
          ...(projects.length ? ['-', { header: L('プロジェクトに入れる', 'Move to project') },
            ...projects.map((p) => ({ label: p.name, on: c.project === p.id, run: () => invoke('move_to_project', { conversation: c.id, project: p.id }) })),
            c.project ? { label: L('プロジェクトから出す', 'Remove from project'), run: () => invoke('move_to_project', { conversation: c.id, project: null }) } : null] : []),
          '-',
          { label: L('消す', 'Delete'), danger: true, run: () => invoke('delete_conversation', { id: c.id }) },
        ]) },
        icon(c.mode === 'work' ? 'folder' : 'bubble'),
        h('span', c.title || L('（無題）', '(Untitled)')),
      );
      if (C && c.id === C.id) row.setAttribute('aria-current', 'true');
      list.append(pressable(row));
    }
  }
  // 描き直しても、キーボードで選んでいた行から離れない
  if (held) for (const r of list.querySelectorAll('[data-id]')) if (r.getAttribute('data-id') === held) r.focus();
  $('new-chat').disabled = S.generating;
  $('new-menu').disabled = S.generating;
}

function rename(c) {
  const field = h('input', { type: 'text', value: c.title, placeholder: L('名前', 'Name') });
  alertBox(L('会話の名前', 'Rename conversation'), null, [
    { label: L('変える', 'Rename'), primary: true, run: () => invoke('rename_conversation', { id: c.id, title: field.value }) },
    { label: L('やめる', 'Cancel'), cancel: true },
  ], field);
}

function protectionLook() {
  const d = S.decision;
  const color = d.halted ? 'pink' : d.duty < 0.999 ? 'amber' : 'green';
  const pct = Math.round(d.duty * 100);
  return { d, color, pct };
}

let footerKey = '';
function renderFooter() {
  const { d, color, pct } = protectionLook();
  const chip = S.reading.chipC;
  const key = JSON.stringify([d, chip, S.update, S.updateReady, S.updateDownloading, LANG]);
  if (key === footerKey) return;
  footerKey = key;
  const f = $('side-footer');
  f.replaceChildren(
    !S.update
      ? null
      : S.updateReady
        ? h('button.update-btn', { title: L('アプリを終えて新しい版を入れ、開き直します。終了したときにも入ります。', 'Quits, installs the new version and reopens. It is also installed when you quit.'), onclick: () => invoke('install_update') },
            icon('down'), L(`再起動して ${S.update.version} にアップデート`, `Restart to Update to ${S.update.version}`))
        : S.updateDownloading
          ? h('button.update-btn', { disabled: true }, h('div.spinner'), L(`新しい版 ${S.update.version} を準備中…`, `Preparing Version ${S.update.version}…`))
          : h('button.update-btn', { title: L('ダウンロードのページを開きます', 'Opens the download page'), onclick: () => invoke('open_release') }, icon('down'), L(`新しい版 ${S.update.version} を入手`, `Get Version ${S.update.version}`)),
    h(
      'div.footer-row',
      h(
        'button.prot-btn',
        { title: L('PC の保護の様子', 'PC protection status'), onclick: (e) => protectionPopover(e.currentTarget) },
        h('span.c-' + color, icon(d.halted ? 'pause' : 'shield')),
        h('div', { style: { minWidth: 0 } },
          h('div.t1', d.halted ? L('保護のため停止中', 'Paused') : d.duty < 0.999 ? L(`速さ ${pct}%`, `Speed ${pct}%`) : L('全速', 'Full Speed')),
          h('div.t2.digits', chip != null ? L(`チップ ${Math.round(chip)}℃`, `Chip ${Math.round(chip)}℃`) : L('PC の保護', 'PC Protection')),
        ),
      ),
      h('button.icon-btn', { title: L('モデル', 'Models'), onclick: () => openModels() }, icon('box')),
      h('button.icon-btn', { title: L('設定（Ctrl+,）', 'Settings (Ctrl+,)'), onclick: () => openSettings() }, icon('gear')),
    ),
  );
}

function renderHeader() {
  if (!C) return;
  $('title').textContent = C.title || (isWork() ? L('新しい作業', 'New Work Session') : L('新しい会話', 'New Chat'));
  const proj = C.project && S && (S.config.projects || []).find((p) => p.id === C.project);
  $('subtitle').textContent = [proj ? proj.name : null, isWork() ? (C.workspace ? tilde(C.workspace) : L('作業フォルダが決まっていません', 'No work folder')) : null].filter(Boolean).join(' · ');
  document.title = 'lisorizon-winX';
}

function renderToolbar() {
  // モデル
  const mm = $('model-menu');
  const name = S.loadingName ? L(`${S.loadingName} を読み込み中…`, `Loading ${S.loadingName}…`) : S.chatModel || L('モデルを選ぶ', 'Choose a Model');
  mm.replaceChildren(icon('sparkle'), h('span.name', name), icon('chevron-down', 'sm'));
  mm.disabled = S.generating;
  // 会話の長さ
  const slot = $('meter-slot');
  const limit = (S.usage && S.usage.limit) || (S.limits && (isWork() ? S.limits.work : S.limits.chat));
  slot.replaceChildren();
  if (limit) {
    const used = (S.usage && S.usage.prompt) || 0;
    const ratio = Math.min(1, used / Math.max(limit, 1));
    const color = ratio > 0.8 ? 'var(--amber)' : 'var(--accent)';
    const c = 2 * Math.PI * 6;
    const b = h('button.meter', { title: L(`会話の長さ ${fmtTokens(used)} / ${fmtTokens(limit)}`, `Conversation length ${fmtTokens(used)} / ${fmtTokens(limit)}`) });
    b.innerHTML = `<svg width="17" height="17" viewBox="0 0 16 16"><circle cx="8" cy="8" r="6" fill="none" stroke="currentColor" stroke-opacity=".14" stroke-width="2.5"/><circle cx="8" cy="8" r="6" fill="none" stroke="${color}" stroke-width="2.5" stroke-linecap="round" stroke-dasharray="${Math.max(0.02, ratio) * c} ${c}" transform="rotate(-90 8 8)"/></svg>`;
    b.onclick = () =>
      popover(b, h('div.panel',
        h('h4', L('会話の長さ', 'Conversation Length')),
        h('div.gauge', h('div', { style: { width: ratio * 100 + '%', background: color } })),
        h('div.digits', L(`${fmtTokens(used)} / ${fmtTokens(limit)} 字句`, `${fmtTokens(used)} / ${fmtTokens(limit)} tokens`)),
        S.speed ? h('div.secondary.digits', L(`最後の返事：${S.speed.toFixed(1)} 字句/秒`, `Last reply: ${S.speed.toFixed(1)} tok/s`)) : null,
        h('div.caption', L('上限に近づくと、それまでの会話を要約して縮めます。', 'Near the limit, earlier messages are summarized.')),
      ));
    slot.append(b);
  }
  // 道具
  const on = C && C.tools != null ? C.tools : S.config.agent.tools;
  const t = $('tools-toggle');
  t.replaceChildren(icon('wrench'), L('道具', 'Tools'));
  t.classList.toggle('on', on);
  t.title = L('道具を使う（ファイル・計算・Web など）', 'Use tools (files, calculator, web…)');
  t.disabled = S.generating;
  t.onclick = () => invoke('set_conversation_options', { tools: !on });
}

function modelMenu() {
  const ready = S.loaded.filter((m) => !m.loading);
  const items = [];
  if (ready.length) {
    items.push({ header: L('モデル', 'Model') });
    for (const m of ready) items.push({ label: m.name, icon: m.vision ? 'photo' : null, on: m.name === S.chatModel, run: () => invoke('set_chat_model', { name: m.name }) });
    items.push('-');
  }
  items.push({ label: L('モデルを管理…', 'Manage Models…'), run: () => openModels() });
  menu($('model-menu'), items);
}

function optionsMenu() {
  const approval = (C && C.approval) || S.config.agent.approval;
  const live = C ? C.messages.filter((m) => !m.compacted).length : 0;
  const items = [{ header: L('許す範囲', 'Approval') }];
  for (const a of ['ask', 'auto-edit', 'full-auto']) items.push({ label: APPROVAL[a](), on: a === approval, run: () => invoke('set_conversation_options', { approval: a }) });
  if (isWork()) {
    items.push('-');
    items.push({ label: L('作業フォルダを変える…', 'Change Work Folder…'), off: S.generating, run: async () => {
      const f = await chooseFolder(L('作業フォルダを選んでください', 'Choose a work folder'));
      if (f) invoke('set_workspace', { path: f });
    } });
    items.push({ label: L('変更を点検してもらう', 'Review Changes'), off: S.generating || !C.workspace, run: () => invoke('review') });
  }
  items.push('-');
  items.push({ label: L('会話を今すぐ要約して縮める', 'Summarize and Shorten Now'), off: S.generating || live <= 2, run: () => invoke('compact') });
  items.push({ label: L('Markdown で書き出す…', 'Export as Markdown…'), off: !C || !C.messages.length, run: () => exportChat(C.id, C.title) });
  menu($('options'), items);
}

function renderWelcome() {
  const w = $('welcome');
  const empty = !C || C.messages.length === 0;
  w.classList.toggle('on', empty);
  if (!empty) return;
  const key = JSON.stringify([S.chatModel == null, isWork(), LANG]);
  if (w.dataset.key === key) return;
  w.dataset.key = key;
  const canvas = h('canvas', { style: { width: '300px', height: '90px' } });
  w.replaceChildren(
    h('div.stars', canvas, h('div.logo')),
    h('h2', S.chatModel == null ? L('モデルを選ぶと始められます', 'Choose a model to begin') : isWork() ? L('このフォルダで、何をしましょう？', 'What should we do in this folder?') : L('何でも話しかけてください', 'How can I help?')),
    h('p', isWork()
      ? L('ファイルを読み書きし、コマンドで確かめます。変える前にはたずねます。', "I can read and edit files and run commands. I'll ask before changing anything.")
      : L('PC が熱くなったら、自分でゆっくりになります。', 'I slow down by myself when your PC gets warm.')),
    S.chatModel == null ? h('button.btn.primary', { onclick: () => openModels() }, L('モデルを選ぶ…', 'Choose a Model…')) : null,
  );
  requestAnimationFrame(() => starField(canvas, 26, matchMedia('(prefers-color-scheme: dark)').matches ? '#ffffff' : 'rgba(97,107,237,.7)'));
}

// MARK: 発言

function attachmentsEl(list) {
  return h('div.chips-row', list.map((a) => h('span.chip', { title: a.name }, icon(a.kind === 'image' ? 'photo' : 'doc'), h('span', a.name))));
}

function actBtn(ic, title, run, cls = '') {
  return h('button' + cls, { title, onclick: (e) => { e.stopPropagation(); run(); } }, icon(ic));
}

function messageEl(m) {
  if (m.role === 'user') {
    const el = h('div.msg-user', { 'data-id': m.id },
      m.skill ? h('div.chips-row', h('span.chip.skill', { title: L('スキル', 'Skill') }, icon('book'), h('span', '/' + m.skill.name))) : null,
      m.attachments && m.attachments.length ? attachmentsEl(m.attachments) : null,
      m.text ? h('div.bubble', m.text) : null);
    if (!m.compacted) {
      el.append(h('div.msg-actions',
        m.text ? actBtn('copy', L('コピー', 'Copy'), () => invoke('copy_text', { text: m.text })) : null,
        actBtn('pencil', L('直して送り直す', 'Edit and resend'), () => editMessage(el, m)),
        actBtn('undo', L('この頼みより前の状態にファイルを戻す', 'Restore files to before this request'), () => restoreFiles(m), '.undo-files')));
    }
    return el;
  }
  if (m.role === 'tool') return toolCard(m);
  // 道具を呼んだだけの、空の返事は見せない
  if (!m.text && !m.thinking && m.toolCalls && m.toolCalls.length) return h('div', { 'data-id': m.id, style: { display: 'none' } });
  const el = h('div.msg-reply', { 'data-id': m.id });
  fillReply(el, m);
  return el;
}

function fillReply(el, m) {
  const wasOpen = el.querySelector('details') && el.querySelector('details').open;
  el.replaceChildren(
    m.thinking
      ? h('details.disclose', { open: wasOpen }, h('summary', icon('chevron-right', 'chev'), icon('sparkle'), L('考えた過程', 'Thinking')), h('div.body.selectable', m.thinking))
      : null,
    m.attachments && m.attachments.length ? attachmentsEl(m.attachments) : null,
    m.text ? mdEl(m.text) : S && S.generating && C && C.messages[C.messages.length - 1] === m ? h('div.spinner') : null,
    m.text ? h('div.msg-actions',
      actBtn('copy', L('コピー', 'Copy'), () => invoke('copy_text', { text: m.text })),
      actBtn('retry', L('作り直す', 'Regenerate'), () => regenerate(m), '.retry')) : null,
  );
}

// MARK: 直す・作り直す・ファイルを戻す

/** 利用者の発言 id から後ろの頼みに、ファイルの変更の控えがあるか */
function hasCheckpointFrom(id) {
  if (!C || !S || !S.checkpoints || !S.checkpoints.length) return false;
  const i = C.messages.findIndex((x) => x.id === id);
  return i >= 0 && C.messages.slice(i).some((x) => x.role === 'user' && S.checkpoints.includes(x.id));
}

/** 最後の返事に「作り直す」を出し、控えのある頼みに「ファイルを戻す」を出す */
function refreshActions() {
  if (!C) return;
  document.body.classList.toggle('generating', !!(S && S.generating));
  const box = $('messages');
  box.querySelectorAll('.msg-reply.last').forEach((e) => e.classList.remove('last'));
  const lastReply = [...C.messages].reverse().find((m) => m.role === 'assistant' && m.text);
  const lastUser = [...C.messages].reverse().find((m) => m.role === 'user');
  if (lastReply && lastUser && C.messages.indexOf(lastReply) > C.messages.indexOf(lastUser)) {
    const el = box.querySelector(`[data-id="${lastReply.id}"]`);
    if (el) el.classList.add('last');
  }
  for (const m of C.messages) {
    if (m.role !== 'user') continue;
    const el = box.querySelector(`[data-id="${m.id}"]`);
    if (el) el.classList.toggle('has-cp', hasCheckpointFrom(m.id));
  }
}

function precedingUser(m) {
  const i = C.messages.indexOf(m);
  for (let j = i - 1; j >= 0; j--) if (C.messages[j].role === 'user') return C.messages[j];
  return null;
}

/** ファイルの変更があるときは、戻すかたずねてから進める */
function withRestoreChoice(id, go) {
  if (!hasCheckpointFrom(id)) return go(false);
  alertBox(L('ファイルの変更も戻しますか？', 'Also undo the file changes?'),
    L('この頼みのあとで AI が道具で変えたファイルを、前の状態に戻せます。コマンドで変わったものは戻せません。', 'Files the AI changed with its tools after this request can be put back. Changes made by commands cannot.'), [
      { label: L('戻して進める', 'Undo and continue'), primary: true, run: () => go(true) },
      { label: L('ファイルはそのまま', 'Keep files'), run: () => go(false) },
      { label: L('やめる', 'Cancel'), cancel: true },
    ]);
}

function regenerate(m) {
  if (S.generating) return;
  const u = precedingUser(m);
  if (!u) return;
  withRestoreChoice(u.id, (restore) => invoke('rewind', { id: u.id, text: null, restore }));
}

function editMessage(el, m) {
  if (S.generating || el.querySelector('.edit-box')) return;
  const field = h('textarea', { value: (m.skill ? '/' + m.skill.name + ' ' : '') + m.text, spellcheck: false });
  const cp = hasCheckpointFrom(m.id);
  const restore = h('input', { type: 'checkbox', checked: cp });
  const cancel = () => box.replaceWith(...saved);
  const send = () => invoke('rewind', { id: m.id, text: field.value, restore: cp && restore.checked });
  const box = h('div.edit-box', field,
    h('div.buttons',
      cp ? h('label', restore, L('ファイルの変更も戻す', 'Also undo file changes')) : null,
      h('span.spacer'),
      h('button.btn', { onclick: cancel }, L('やめる', 'Cancel')),
      h('button.btn.primary', { onclick: send }, L('送る', 'Send'))));
  field.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' && !e.shiftKey && !e.isComposing && e.keyCode !== 229) {
      e.preventDefault();
      send();
    } else if (e.key === 'Escape') cancel();
  });
  const saved = [...el.children];
  el.replaceChildren(box);
  field.style.height = Math.min(field.scrollHeight + 4, 300) + 'px';
  field.focus();
  field.setSelectionRange(field.value.length, field.value.length);
}

function restoreFiles(m) {
  if (S.generating) return;
  alertBox(L('ファイルを戻しますか？', 'Restore files?'),
    L('この頼みから後で AI が道具で変えたファイルを、この頼みの前の状態に戻します。会話はそのまま残ります。コマンドで変わったものは戻せません。', 'Files the AI changed with its tools from this request on are put back as they were before it. The conversation stays. Changes made by commands cannot be undone.'), [
      { label: L('戻す', 'Restore'), primary: true, run: () => invoke('restore_files', { id: m.id }) },
      { label: L('やめる', 'Cancel'), cancel: true },
    ]);
}

/** 計画（update_plan）の結果をチェックリストにする */
function planCard(m) {
  const rows = m.text.split('\n').map((l) => l.match(/^- \[(x|>| )\] (.*)$/)).filter(Boolean);
  if (!rows.length) return null;
  return h('div.plan', { 'data-id': m.id },
    h('div.plan-head', icon('summary'), L('計画', 'Plan'), h('span.caption', `${rows.filter((r) => r[1] === 'x').length}/${rows.length}`)),
    rows.map((r) => h('div.plan-row.' + (r[1] === 'x' ? 'done' : r[1] === '>' ? 'doing' : 'todo'), h('span.box', r[1] === 'x' ? '✓' : r[1] === '>' ? '▶' : ''), h('span', r[2]))));
}

function toolCard(m) {
  if (m.toolName === 'update_plan' && m.toolUse && m.toolUse.status === 'done') {
    const p = planCard(m);
    if (p) return p;
  }
  const use = m.toolUse;
  const st = use && use.status;
  const [ic, color] = st === 'done' ? ['check', 'green'] : st === 'denied' ? ['hand', 'amber'] : ['warning', 'pink'];
  const card = h('div.tool', { 'data-id': m.id });
  const head = h('button.head', { onclick: () => card.classList.toggle('open') }, h('span.c-' + color, icon(ic)), h('span', (use && use.summary) || m.toolName || 'tool'), icon('chevron-right', 'chev'));
  card.append(head, h('div.out', use && use.diff ? diffEl(use.diff) : null, use && use.diff ? h('div', { style: { height: '6px' } }) : null, h('pre.box.mono.selectable', m.text)));
  if (use && use.images && use.images.length) card.append(h('div.made', use.images.map((f) => chatMedia(f, use.summary))));
  return card;
}

function nearBottom() {
  const s = $('scroll');
  return s.scrollHeight - s.scrollTop - s.clientHeight < 120;
}
function toBottom() {
  const s = $('scroll');
  s.scrollTop = s.scrollHeight;
}

function renderMessages(full) {
  const box = $('messages');
  const stick = full || nearBottom();
  if (full) box.replaceChildren();
  const shown = new Set([...box.children].map((e) => e.dataset.id).filter(Boolean));
  if (C && !box.querySelector('[data-summary]') && C.summary) {
    box.prepend(h('div.summary-card', { 'data-summary': '1' }, h('details.disclose', h('summary', icon('chevron-right', 'chev'), icon('summary'), L('ここより前の会話は要約しました', 'Earlier messages were summarized')), h('div.body.selectable', C.summary))));
  }
  const status = $('status-line');
  for (const m of C.messages) {
    if (m.compacted || shown.has(m.id)) continue;
    const el = messageEl(m);
    status ? box.insertBefore(el, status) : box.append(el);
  }
  renderStatus();
  renderWelcome();
  refreshActions();
  if (stick) toBottom();
}

function updateLast() {
  const m = C.messages[C.messages.length - 1];
  if (!m) return;
  const stick = nearBottom();
  const el = $('messages').querySelector(`[data-id="${m.id}"]`);
  if (!el) return renderMessages(false);
  if (m.role === 'assistant') {
    const hidden = !m.text && !m.thinking && m.toolCalls && m.toolCalls.length;
    if (hidden) el.style.display = 'none';
    else if (el.classList.contains('msg-reply')) fillReply(el, m);
    else el.replaceWith(messageEl(m));
  }
  if (stick) toBottom();
}

function statusText() {
  const s = S.status;
  switch (s.kind) {
    case 'thinking': return L('考えています…', 'Thinking…');
    case 'runningTool': return s.text;
    case 'waitingApproval': return L('許可を待っています', 'Waiting for your approval');
    case 'compacting': return L('会話を要約して縮めています…', 'Summarizing earlier messages…');
    default: return L('準備しています…', 'Getting ready…');
  }
}

function renderStatus() {
  const box = $('messages');
  let el = $('status-line');
  if (!S || !S.generating) return el && el.remove();
  if (!el) {
    el = h('div.status-line#status-line');
    box.append(el);
  } else if (el !== box.lastElementChild) box.append(el);
  el.replaceChildren(h('div.spinner'), h('span.t', statusText()), S.decision.halted ? h('span.c-pink', { style: { display: 'inline-flex', gap: '5px', alignItems: 'center' } }, icon('pause-line'), L('保護のため一時停止中', 'Paused for protection')) : null);
}

// MARK: 許可

let approvalKey = '';
function renderApproval() {
  const slot = $('approval-slot');
  const r = S.approval;
  const key = JSON.stringify(r);
  if (key === approvalKey) return;
  approvalKey = key;
  slot.replaceChildren();
  if (!r) return;
  const detail = r.detail
    ? r.detail.startsWith('--- ') ? diffEl(r.detail) : h('pre.box.mono.selectable', { style: { maxHeight: '160px' } }, r.detail)
    : null;
  const allow = h('button.btn.primary', { onclick: () => invoke('answer', { decision: 'allow' }) }, L('許す', 'Allow'));
  slot.append(h('div.approval',
    h('div.top', icon('hand'), h('div', h('div.sum.selectable', r.summary), h('div.secondary', (RISK[r.risk] || (() => ''))()))),
    detail,
    h('div.buttons',
      h('button.btn', { onclick: () => invoke('answer', { decision: 'deny' }) }, L('断る', 'Deny')),
      h('span.spacer'),
      r.risk !== 'memory' ? h('button.btn', { onclick: () => invoke('answer', { decision: 'allowForConversation' }) }, L('この会話では許す', 'Allow for This Chat')) : null,
      allow),
  ));
  allow.focus();
}

// MARK: 入力欄

function canSend() {
  return S && S.chatModel != null && !S.generating && (input.value.trim() !== '' || S.attachments.length > 0);
}

function renderComposer() {
  input.placeholder = isWork() ? L('してほしい作業', 'Describe a task') : L('メッセージ', 'Message');
  const chips = $('chips');
  const key = JSON.stringify(S.attachments);
  if (chips.dataset.key !== key) {
    chips.dataset.key = key;
    chips.replaceChildren(...S.attachments.map((a) => h('span.chip', { title: a.name }, icon(a.kind === 'image' ? 'photo' : 'doc'), h('span', a.name),
      h('button', { title: L('外す', 'Remove'), onclick: () => invoke('remove_attachment', { id: a.id }) }, icon('xcircle')))));
  }
  const b = $('send');
  if (S.generating) {
    b.className = 'round-btn stop';
    b.replaceChildren(icon('stop', 'big'));
    b.title = L('止める（Ctrl+.）', 'Stop (Ctrl+.)');
    b.disabled = false;
  } else {
    b.className = 'round-btn';
    b.replaceChildren(icon('arrow-up', 'big'));
    b.title = L('送る（Enter）', 'Send (Enter)');
    b.disabled = !canSend();
  }
}

function grow() {
  input.style.height = 'auto';
  input.style.height = Math.min(input.scrollHeight, 220) + 'px';
}

function submit() {
  if (!canSend()) return;
  invoke('send', { text: input.value });
  input.value = '';
  grow();
  renderComposer();
  renderSlash();
}

// MARK: 「/」でスキルを呼ぶ

const slash = { items: [], sel: 0 };
function slashMatches() {
  const v = input.value;
  const m = v.match(/^\/([^\s]*)$/);
  if (!m || !S || !S.skills) return [];
  const q = m[1].toLowerCase();
  return S.skills.filter((k) => k.enabled && (k.source !== 'workspace' || isWork()) && k.name.toLowerCase().includes(q))
    .sort((a, b) => (b.name.toLowerCase().startsWith(q) ? 1 : 0) - (a.name.toLowerCase().startsWith(q) ? 1 : 0));
}
function renderSlash() {
  const box = $('slash');
  slash.items = slashMatches();
  if (slash.sel >= slash.items.length) slash.sel = 0;
  box.classList.toggle('on', slash.items.length > 0);
  box.replaceChildren(
    slash.items.length ? h('div.label', L('スキル', 'Skills')) : null,
    slash.items.map((k, i) => h('div.item' + (i === slash.sel ? '.sel' : ''), { onmousedown: (e) => { e.preventDefault(); pickSlash(i); } },
      icon('book'), h('span', '/' + k.name), h('span.caption', k.description))));
}
function pickSlash(i) {
  const k = slash.items[i];
  if (!k) return;
  input.value = '/' + k.name + ' ';
  slash.items = [];
  renderSlash();
  grow();
  renderComposer();
  input.focus();
}

input.addEventListener('input', () => {
  grow();
  renderComposer();
  renderSlash();
});
input.addEventListener('blur', () => setTimeout(() => $('slash').classList.remove('on'), 100));
input.addEventListener('keydown', (e) => {
  if (slash.items.length && $('slash').classList.contains('on')) {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      slash.sel = (slash.sel + (e.key === 'ArrowDown' ? 1 : slash.items.length - 1)) % slash.items.length;
      return renderSlash();
    }
    if ((e.key === 'Enter' || e.key === 'Tab') && !e.isComposing && e.keyCode !== 229) {
      e.preventDefault();
      return pickSlash(slash.sel);
    }
    if (e.key === 'Escape') {
      e.preventDefault();
      $('slash').classList.remove('on');
      return;
    }
  }
  // 日本語の変換中の Enter は送らない
  if (e.key === 'Enter' && !e.shiftKey && !e.isComposing && e.keyCode !== 229) {
    e.preventDefault();
    submit();
  }
});
input.addEventListener('focus', () => $('composer').classList.add('focus'));
input.addEventListener('blur', () => $('composer').classList.remove('focus'));
$('send').addEventListener('click', () => (S.generating ? invoke('stop') : submit()));
$('attach').addEventListener('click', async () => {
  const files = await chooseFiles();
  if (files.length) invoke('attach', { paths: files });
});
$('mic').addEventListener('mousedown', (e) => e.preventDefault()); // 入力欄から焦点を外さない
$('mic').addEventListener('click', async () => {
  input.focus();
  try {
    await invoke('voice_typing');
  } catch (e) {
    showError(String(e));
  }
});
$('model-menu').addEventListener('click', modelMenu);
$('options').addEventListener('click', optionsMenu);
$('new-chat').addEventListener('click', () => newChat());
$('new-menu').addEventListener('click', () => menu($('new-split'), [
  { label: L('新しい会話', 'New Chat'), run: () => newChat() },
  { label: L('新しい作業…', 'New Work Session…'), run: () => newWork() },
]));
let searchTimer;
$('search').addEventListener('input', (e) => {
  clearTimeout(searchTimer);
  searchTimer = setTimeout(() => invoke('search', { query: e.target.value }), 150);
});

function newChat() {
  if (S.generating) return;
  goto('chat');
  invoke('new_conversation', { work: false });
  input.focus();
}
async function newWork() {
  if (S.generating) return;
  const f = await chooseFolder(L('作業フォルダを選んでください', 'Choose a work folder'));
  if (f) {
    goto('chat');
    invoke('new_conversation', { work: true, workspace: f });
    input.focus();
  }
}

document.addEventListener('keydown', (e) => {
  if (!e.ctrlKey || e.altKey) return;
  if (e.key === 'n' || e.key === 'N') {
    e.preventDefault();
    e.shiftKey ? newWork() : newChat();
  } else if (e.key === ',') {
    e.preventDefault();
    openSettings();
  } else if (e.key === '.') {
    e.preventDefault();
    invoke('stop');
  } else if (e.key === 'q' || e.key === 'Q') {
    e.preventDefault();
    invoke('quit');
  }
});
// 右クリックの既定のメニュー（再読み込みなど）は出さない。文を選んでいるときは写せるようにする
document.addEventListener('contextmenu', (e) => {
  if (e.defaultPrevented) return;
  const text = String(getSelection());
  if (e.target.closest('input, textarea')) return;
  e.preventDefault();
  if (text) contextMenu(e, [{ label: L('コピー', 'Copy'), run: () => invoke('copy_text', { text }) }]);
});

$('nav-create').addEventListener('click', () => goto('create'));
$('nav-train').addEventListener('click', () => goto('train'));

// MARK: 知らせ

let shownError = false;
function showError(msg) {
  shownError = true;
  alertBox(L('お知らせ', 'Notice'), msg, [{ label: 'OK', primary: true, cancel: true }]);
  invoke('dismiss_error');
  setTimeout(() => (shownError = false), 0);
}

let shownKey = false;
function showNewKey(k) {
  shownKey = true;
  const done = () => {
    shownKey = false;
    invoke('clear_new_key');
  };
  alertBox(L('新しい鍵', 'New API key'),
    L(`「${k.name}」の鍵です。この画面を閉じると二度と見られません。\n\n`, `The key for “${k.name}”. You can't see it again after closing.\n\n`) + k.secret,
    [
      { label: L('コピーして閉じる', 'Copy and close'), primary: true, run: () => { invoke('copy_text', { text: k.secret }); done(); } },
      { label: L('閉じる', 'Close'), cancel: true, run: done, onDismiss: done },
    ]);
}

// MARK: ファイルを落とす

(async () => {
  const wv = T.webview.getCurrentWebview();
  await wv.onDragDropEvent((e) => {
    const p = e.payload;
    $('drop-ring').classList.toggle('on', p.type === 'enter' || p.type === 'over');
    if (p.type === 'drop' && p.paths && p.paths.length) invoke('attach', { paths: p.paths });
  });
})();

// MARK: 起動画面（約 3 秒。クリックか Esc で早く消せる）

function splash() {
  const cv = $('splash');
  if (cv.classList.contains('on')) return;
  const still = matchMedia('(prefers-reduced-motion: reduce)').matches;
  const logo = new Image();
  // ロゴがなければ（改変したアプリなど）、起動画面は出さない
  logo.onerror = () => {
    cancelAnimationFrame(raf);
    cv.classList.remove('on');
    cv.style.opacity = 0;
  };
  logo.src = 'lisorizon_logo.png';
  const length = still ? 1.2 : 3.0;
  let start = performance.now(), out = null, raf = 0;
  cv.classList.add('on');
  cv.style.opacity = 1;
  const ramp = (t, from, len) => {
    const x = Math.min(1, Math.max(0, (t - from) / len));
    return x * x * (3 - 2 * x);
  };
  const leave = (d) => {
    if (out !== null) return;
    out = performance.now();
    cv.style.transition = `opacity ${still ? Math.min(d, 0.4) : d}s ease-in-out`;
    cv.style.opacity = 0;
    setTimeout(() => {
      cv.classList.remove('on');
      cv.style.transition = '';
      cancelAnimationFrame(raf);
      input.focus();
    }, (still ? Math.min(d, 0.4) : d) * 1000);
  };
  cv.onclick = () => leave(0.5);
  const key = (e) => {
    if (e.key === 'Escape') {
      document.removeEventListener('keydown', key);
      leave(0.5);
    }
  };
  document.addEventListener('keydown', key);
  const frame = () => {
    const dpr = devicePixelRatio || 1;
    const W = innerWidth, H = innerHeight;
    if (cv.width !== W * dpr) {
      cv.width = W * dpr;
      cv.height = H * dpr;
    }
    const c = cv.getContext('2d');
    c.setTransform(dpr, 0, 0, dpr, 0, 0);
    const t = still ? 1.5 : (performance.now() - start) / 1000;
    const width = Math.min(W * 0.6, 620), mx = W / 2, my = H * 0.45;
    c.globalAlpha = 1;
    c.fillStyle = '#000';
    c.fillRect(0, 0, W, H);
    const g = c.createRadialGradient(mx, my, 0, mx, my, W * 0.7);
    g.addColorStop(0, 'rgb(15,26,69)');
    g.addColorStop(1, 'rgb(3,5,18)');
    c.globalAlpha = ramp(t, 0, 0.7);
    c.fillStyle = g;
    c.fillRect(0, 0, W, H);
    for (let i = 0; i < 110; i++) {
      const r = 0.5 + 1.3 * Math.pow(unit(i, 3), 3);
      c.globalAlpha = ramp(t, 0.1 + 0.7 * unit(i, 5), 0.6) * (0.3 + 0.6 * unit(i, 4));
      c.fillStyle = 'rgb(204,227,255)';
      c.beginPath();
      c.arc(unit(i, 1) * W + r, unit(i, 2) * H + r, r, 0, Math.PI * 2);
      c.fill();
    }
    // 星の輪
    const trim = ramp(t, 0.5, 1.1);
    if (trim > 0) {
      c.save();
      c.translate(mx, my);
      c.rotate((-9 * Math.PI) / 180);
      const lg = c.createLinearGradient(-width * 0.56, 0, width * 0.56, 0);
      lg.addColorStop(0, 'rgba(204,227,255,.1)');
      lg.addColorStop(0.5, 'rgba(204,227,255,.8)');
      lg.addColorStop(1, 'rgba(107,168,255,.2)');
      c.globalAlpha = 1;
      c.strokeStyle = lg;
      c.lineWidth = 1.2;
      c.shadowColor = 'rgb(107,168,255)';
      c.shadowBlur = 6;
      c.beginPath();
      c.ellipse(0, 0, width * 0.56, width * 0.21, 0, 0, Math.PI * 2 * trim);
      c.stroke();
      c.restore();
    }
    // ロゴ
    if (logo.complete && logo.naturalWidth) {
      const leaving = out !== null && !still;
      const s = (0.93 + 0.07 * ramp(t, 0.6, 1.1)) * (leaving ? 1.06 : 1);
      const lw = width * s, lh = (lw * logo.naturalHeight) / logo.naturalWidth;
      c.save();
      c.globalAlpha = ramp(t, 0.6, 0.8);
      c.filter = `blur(${10 * (1 - ramp(t, 0.6, 0.9)) + (leaving ? 8 : 0)}px)`;
      c.shadowColor = 'rgba(107,168,255,.7)';
      c.shadowBlur = 22;
      c.drawImage(logo, mx - lw / 2, my - lh / 2, lw, lh);
      c.restore();
    }
    // 名前
    c.globalAlpha = ramp(t, 1.3, 0.7);
    c.fillStyle = 'rgb(204,227,255)';
    c.textAlign = 'center';
    c.font = '600 17px "Segoe UI Variable Display", "Segoe UI", sans-serif';
    c.fillText('lisorizon-winX', mx, my + width * 0.3);
    c.globalAlpha *= 0.75;
    c.font = '12px "Segoe UI", "Yu Gothic UI", sans-serif';
    c.fillText(L('速さより、PC をいたわる。', 'Your PC comes before speed.'), mx, my + width * 0.3 + 22);
    if (t > length && out === null) leave(still ? 0.4 : 0.9);
    if (cv.classList.contains('on')) raf = requestAnimationFrame(frame);
  };
  raf = requestAnimationFrame(frame);
}

// MARK: 始める

(async () => {
  await T.event.listen('state', (e) => onState(e.payload));
  await T.event.listen('conv', (e) => onConv(e.payload));
  await T.event.listen('shown', () => splash());
  onState(await invoke('snapshot'));
  onConv({ type: 'replace', conversation: await invoke('current') });
  grow();
  // 窓を出して始めたときは、起動画面を出す（窓を出さずに始めたときは、開いたときに出す）
  if (await T.window.getCurrentWindow().isVisible()) splash();
})();

// MARK: プロジェクト

/** プロジェクトを作る・直す（p が null なら作る） */
function projectDialog(p) {
  const draft = p ? structuredClone(p) : { id: crypto.randomUUID(), name: '', instructions: '', files: [], model: null };
  const name = h('input', { type: 'text', value: draft.name, placeholder: L('名前（例：論文・家計・仕事）', 'Name (e.g. Thesis, Budget, Work)') });
  const instr = h('textarea.field', { value: draft.instructions, placeholder: L('このプロジェクトの会話で、いつも AI に渡す指示', 'Instructions the AI always gets in this project'), style: { minHeight: '90px' } });
  const files = h('div', { style: { display: 'flex', flexDirection: 'column', gap: '4px' } });
  const drawFiles = () => files.replaceChildren(
    draft.files.map((f, i) => h('div', { style: { display: 'flex', alignItems: 'center', gap: '6px', fontSize: '12px' } }, icon('doc'), h('span', { style: { flex: 1, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }, title: f }, tilde(f)),
      h('button.link-btn', { title: L('外す', 'Remove'), onclick: () => { draft.files.splice(i, 1); drawFiles(); } }, icon('minus')))),
    h('button.btn', { style: { alignSelf: 'flex-start' }, onclick: async () => {
      const picked = await chooseFiles();
      for (const f of picked) if (!draft.files.includes(f)) draft.files.push(f);
      drawFiles();
    } }, L('資料を足す…', 'Add files…')));
  drawFiles();
  const names = [...new Set([...S.loaded.map((m) => m.name), ...S.models.map((m) => m.name)])];
  const model = select(draft.model || '', [['', L('指定しない', 'No preference')], ...names.map((n) => [n, n])], (v) => (draft.model = v || null));
  const box = h('div', { style: { display: 'flex', flexDirection: 'column', gap: '8px', width: '420px', textAlign: 'left' } },
    name, instr,
    h('div.caption', L('資料（文・PDF）。中身をこのプロジェクトの会話で AI に渡します。', 'Reference files (text, PDF). Their text is given to the AI in this project’s chats.')), files,
    h('div', { style: { display: 'flex', alignItems: 'center', gap: '8px' } }, h('span.caption', L('モデル', 'Model')), model),
    h('div.caption', L('モデルは、読み込んであるときに、新しい会話で使います。', 'The model is used for new chats when it is loaded.')));
  alertBox(p ? L('プロジェクトを直す', 'Edit project') : L('新しいプロジェクト', 'New project'), null, [
    { label: p ? L('保存', 'Save') : L('作る', 'Create'), primary: true, run: () => {
      draft.name = name.value.trim();
      draft.instructions = instr.value;
      if (!draft.name) return;
      invoke('save_project', { project: draft });
      if (!p) setTimeout(() => invoke('select_project', { id: draft.id }), 50);
    } },
    { label: L('やめる', 'Cancel'), cancel: true },
  ], box);
}

// MARK: 書き出す

async function exportChat(id, title) {
  const safe = (title || 'chat').replace(/[\\/:*?"<>|]/g, '_').slice(0, 60);
  const path = await T.dialog.save({ title: L('会話を書き出す', 'Export conversation'), defaultPath: safe + '.md', filters: [{ name: 'Markdown', extensions: ['md'] }] });
  if (!path) return;
  try {
    await invoke('export_conversation', { id, path });
  } catch (e) {
    showError(String(e));
  }
}
