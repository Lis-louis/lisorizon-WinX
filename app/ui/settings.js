// 設定・モデルの管理・保護の様子・ライセンス

let sheetRender = null; // 開いているシートを描き直す

function refreshSheets() {
  if (sheetRender) sheetRender();
}

/** 設定を変える（写しを変えてアプリに送る） */
function setConfig(fn) {
  const c = structuredClone(S.config);
  fn(c);
  S.config = c;
  invoke('set_config', { config: c });
}

/** 文の入力は打つたびに描き直さず、離れたときに送る */
function textField(value, placeholder, onchange, opts = {}) {
  const el = h('input', { type: opts.secret ? 'password' : 'text', value: value || '', placeholder: placeholder || '', spellcheck: false, style: opts.style });
  el.addEventListener('change', () => onchange(el.value));
  return el;
}

// MARK: 保護の様子（左の欄の下から開く）

function protectionPopover(anchor) {
  const { d, color, pct } = protectionLook();
  const r = S.reading;
  popover(anchor, h('div.panel', { style: { width: '290px' } },
    h('h4', h('span.c-' + color, icon(d.halted ? 'pause' : 'shield')),
      d.halted ? L('保護のため停止中', 'Paused for protection') : d.duty < 0.999 ? L(`速さを ${pct}% に落としています`, `Slowed to ${pct}%`) : L('全速で動いています', 'Running at full speed')),
    h('div.gauge', h('div', { style: { width: Math.max(0, Math.min(1, d.duty)) * 100 + '%', background: `var(--${color})` } })),
    d.reasons.map((x) => h('div.c-pink', { style: { fontSize: '13px' } }, (REASON[x] || (() => x))())),
    h('div', { style: { display: 'grid', gridTemplateColumns: 'auto 1fr', gap: '4px 16px', fontSize: '13px' } },
      h('span.secondary', L('チップ', 'Chip')), h('span.digits', r.chipC != null ? Math.round(r.chipC) + '℃' : L('読めません', 'Unavailable')),
      h('span.secondary', L('スワップ', 'Swap')), h('span.digits', r.swapGB != null ? r.swapGB.toFixed(1) + ' GB' : '–'),
      h('span.secondary', L('空きメモリ', 'Free memory')), h('span.digits', r.availableGB != null ? r.availableGB.toFixed(1) + ' GB' : '–'),
      r.battery != null ? [h('span.secondary', L('電池', 'Battery')), h('span.digits', r.battery + '%' + (r.onBattery ? L('（電池で動作中）', ' (on battery)') : ''))] : null,
    ),
    h('div', { style: { height: '1px', background: 'var(--line)' } }),
    h('div', { style: { display: 'flex', alignItems: 'center', gap: '10px' } }, h('span', L('強さ', 'Level')),
      select(S.config.protection.level, Object.keys(LEVEL).map((k) => [k, LEVEL[k]()]), (v) => {
        setConfig((c) => (c.protection.level = v));
        closePop();
      })),
    h('div.caption', L('熱くなると AI を遅くし、熱すぎるときは止めます。最低限の保護は切れません。', "The AI slows down when your PC gets hot, and pauses when it's too hot. Basic protection can't be turned off.")),
  ), 'above');
}

// MARK: モデル

function openModels() {
  const body = h('div.form');
  let repo = '';
  const draw = () => {
    const keep = body.scrollTop;
    const focused = document.activeElement && document.activeElement.dataset.keep;
    const rows = [];
    if (!S.models.length) rows.push(h('div.line', h('div.secondary', L('モデルがありません。下でダウンロードするか、フォルダを選んでください。', 'No models yet. Download one below or choose a folder.'))));
    for (const m of S.models) rows.push(modelRow(m));
    const dl = S.download
      ? h('div.line', h('div.lbl', h('div', { style: { fontSize: '13px', marginBottom: '4px' } }, S.download.model), h('div', { style: { display: 'flex', gap: '8px', alignItems: 'center' } }, h('div.progress', h('div', { 'data-dl': 'bar', style: { width: S.download.progress * 100 + '%' } })), h('span.digits.secondary', { 'data-dl': 'pct' }, Math.round(S.download.progress * 100) + '%'))),
          h('button.btn', { onclick: () => invoke('cancel_download') }, L('中止', 'Cancel')))
      : (() => {
          const field = h('input', { type: 'text', value: repo, placeholder: 'ggml-org/gemma-4-E2B-it-GGUF', spellcheck: false, style: { flex: 1 }, 'data-keep': 'repo' });
          const go = h('button.btn.primary', { disabled: !/^[\w.-]+\/[\w.-]+(:[\w.-]+)?$/.test(repo) }, L('ダウンロード', 'Download'));
          field.addEventListener('input', () => {
            repo = field.value.trim();
            go.disabled = !/^[\w.-]+\/[\w.-]+(:[\w.-]+)?$/.test(repo);
          });
          field.addEventListener('keydown', (e) => e.key === 'Enter' && !e.isComposing && !go.disabled && go.click());
          go.onclick = () => {
            invoke('start_download', { repo });
            repo = '';
          };
          return h('div.line', field, go);
        })();
    const pct = S.config.models.memoryPercent;
    const opts = [];
    for (let p = 50; p <= 85; p += 5) opts.push([p, L(`${p}%（${Math.round((S.memoryGB * p) / 100)} GB）`, `${p}% (${Math.round((S.memoryGB * p) / 100)} GB)`)]);
    body.replaceChildren(
      recommendSection(),
      section(L('モデル', 'Models'), rows, L('道具を使うには、道具呼び出しに対応したモデル（Gemma 4・Qwen3 など）を選んでください。', 'To use tools, choose a model that supports tool calling (Gemma 4, Qwen3 and others).')),
      section(L('Hugging Face からダウンロード', 'Download from Hugging Face'), [dl],
        L('GGUF のリポジトリを「作者/モデル名」で入れます。量子化を選ぶときは「:Q8_0」のように足します（初めは Q4_K_M）。画像を読む部品（mmproj）もあれば一緒に取ります。', 'Enter a GGUF repository as author/model-name. Add “:Q8_0” to pick a quantization (Q4_K_M by default). The image part (mmproj) is downloaded too when present.')),
      section(L('場所とメモリ', 'Location and Memory'), [
        line(L('フォルダ', 'Folder'), h('span.val', { title: S.folder }, tilde(S.folder)),
          h('button.btn', { onclick: () => invoke('reveal_models') }, L('開く', 'Open')),
          h('button.btn', { onclick: async () => {
            const f = await chooseFolder(L('モデルのフォルダを選んでください', 'Choose the model folder'));
            if (f) setConfig((c) => (c.models.folder = f));
          } }, L('選ぶ…', 'Choose…'))),
        line(h('span', { title: L('読み込むモデルの合計の上限。大きくするとスワップが増えやすくなります。', 'The total limit for loaded models. Higher values make swap more likely.') }, L('モデルに使うメモリ', 'Memory for models')),
          select(pct, opts, (v) => setConfig((c) => (c.models.memoryPercent = +v)))),
      ]),
    );
    body.scrollTop = keep;
    if (focused) {
      const f = body.querySelector(`[data-keep="${focused}"]`);
      if (f) {
        f.focus();
        f.setSelectionRange(f.value.length, f.value.length);
      }
    }
  };
  const box = h('div.sheet', { style: { width: '580px', height: '620px' } },
    h('div', { style: { padding: '16px 20px 0', fontWeight: 600, fontSize: '15px' } }, L('モデル', 'Models')),
    body,
    h('div.foot', h('span.caption', L('利用条件はモデルごとに違います。', 'Each model has its own license.')), h('span.spacer'),
      h('button.btn', { onclick: () => invoke('refresh_models') }, L('探し直す', 'Rescan')),
      h('button.btn.primary', { onclick: () => close() }, L('完了', 'Done'))),
  );
  let key = '';
  sheetRender = () => {
    // 進み具合だけが変わったときは、全体を描き直さずにバーと % だけを動かす
    // （描き直すと、選択肢やボタンが作り直されてカーソルが合わなくなる）
    const dl = S.download && { ...S.download, progress: undefined };
    const k = JSON.stringify([S.models, S.loaded, S.loadingName, dl, S.config.models, S.folder, S.recommend]);
    if (k !== key) {
      key = k;
      draw();
    } else if (S.download) {
      const bar = body.querySelector('[data-dl="bar"]');
      const pctEl = body.querySelector('[data-dl="pct"]');
      if (bar) bar.style.width = S.download.progress * 100 + '%';
      if (pctEl) pctEl.textContent = Math.round(S.download.progress * 100) + '%';
    }
  };
  const close = sheet(box, { onClose: () => (sheetRender = null) });
  sheetRender();
}

const TIER = {
  light: () => L('軽い・速い', 'Light and fast'),
  balanced: () => L('ちょうどいい', 'Balanced'),
  best: () => L('高性能', 'Most capable'),
};

/** この PC のメモリと GPU から選んだ、おすすめのモデル（3 つ） */
function recommendSection() {
  const r = S.recommend;
  if (!r || !r.hardware) return null; // まだ GPU を調べている
  const hw = r.hardware;
  const gb = (x) => Math.round(x) + ' GB';
  const gpu = hw.gpu
    ? hw.gpu.kind === 'integrated'
      ? L(`${hw.gpu.name}（内蔵・メモリを ${gb(hw.gpu.memoryGb)} まで共有）`, `${hw.gpu.name} (integrated, shares up to ${gb(hw.gpu.memoryGb)})`)
      : L(`${hw.gpu.name}（GPU のメモリ ${gb(hw.gpu.memoryGb)}）`, `${hw.gpu.name} (${gb(hw.gpu.memoryGb)} of GPU memory)`)
    : L('GPU なし（CPU で動かします）', 'No GPU (runs on the CPU)');
  const about = L(
    `この PC：メモリ ${gb(hw.memoryGb)}・${gpu}。モデルに使えるのは約 ${gb(r.budgetGB)} です。`,
    `This PC: ${gb(hw.memoryGb)} of memory · ${gpu}. About ${gb(r.budgetGB)} is available for a model.`,
  ) + (hw.memoryGb < 24
    ? L(' メモリが 32 GB より少ない PC では、動くことを確かめていません。いちばん軽いモデルを使い、ほかのアプリを閉じてください。',
        ' This app has not been tested on PCs with less than 32 GB of memory. Use the lightest model and close other apps.')
    : '');
  if (!r.items.length) {
    return section(L('おすすめのモデル', 'Recommended Models'),
      [h('div.line', h('div.secondary', L('この PC のメモリでは、おすすめできるモデルがありません。ほかのアプリを閉じるか、設定の「モデルに使うメモリ」を増やしてください。', "There isn't enough memory for the recommended models. Close other apps or raise “Memory for models” below.")))], about);
  }
  const busy = S.download != null;
  const rows = r.items.map((m) => {
    const have = S.models.find((x) => x.name === m.name);
    const loaded = S.loaded.find((x) => x.name === m.name);
    const downloading = busy && String(S.download.model || '').split(':')[0] === m.repo.split(':')[0];
    const tags = [h('span', m.sizeGb.toFixed(1) + ' GB')];
    if (m.vision) tags.push(h('span', { title: L('画像も読める', 'Reads images') }, icon('photo', 'sm'), L('画像', 'Images')));
    if (m.moe) tags.push(h('span', { title: L('一度に動かす部分が小さいので、大きさのわりに速い', 'Only part of it runs at a time, so it is fast for its size') }, L('速い作り', 'Fast design')));
    let action;
    if (loaded) action = h('span.secondary', L('使用中', 'In use'));
    else if (have)
      action = h('button.btn', { disabled: S.loadingName != null || !have.fits, onclick: () => invoke('load_model', { name: have.name }) }, L('使う', 'Use'));
    else if (downloading) action = h('div.spinner');
    else
      action = h('button.btn.primary', { disabled: busy, title: busy ? L('ほかのダウンロードが終わるまで待ってください', 'Wait for the other download to finish') : m.repo, onclick: () => invoke('start_download', { repo: m.repo }) }, L('ダウンロード', 'Download'));
    return h('div.line.model-row',
      h('span.tier.tier-' + m.tier, TIER[m.tier]()),
      h('div.lbl', h('div.nm', m.title), h('div.caption', L(m.ja, m.en)), h('div.meta', tags)),
      action);
  });
  return section(L('おすすめのモデル', 'Recommended Models'), rows, about);
}

function modelRow(m) {
  const s = S.loaded.find((l) => l.name === m.name);
  const loading = (s && s.loading) || S.loadingName === m.name;
  const dot = loading ? 'var(--amber)' : s ? 'var(--green)' : 'var(--tertiary)';
  const meta = [h('span', m.gb.toFixed(1) + ' GB')];
  if (m.large) meta.push(h('span', { title: L('PC のメモリの 40% 以上を使うので、読み込むときはほかのモデルを降ろします。', "Uses 40% or more of your PC's memory, so other models are unloaded when it loads.") }, L('大きいモデル・ほかと並べない', 'Large · runs alone')));
  if (loading) meta.push(h('span', L('読み込み中…', 'Loading…')));
  else if (s) {
    meta.push(h('span', s.busy ? L('使用中', 'In use') : L('読み込み済み', 'Loaded')));
    if (s.vision) meta.push(h('span', { title: L('画像も読む', 'Reads images') }, icon('photo', 'sm')));
    meta.push(h('span', s.gpu ? 'GPU' : 'CPU'));
  } else if (m.vision) meta.push(h('span', { title: L('画像を読む部品があります', 'Has an image part') }, icon('photo', 'sm')));
  const more = h('button.link-btn', { title: L('画像を読む形で読み込むか（次に読み込むときから）', 'Whether to load with image support (from the next load)') }, icon('dots'));
  more.onclick = () => menu(more, [{ header: L('読み込み方', 'Load as') }, ...['auto', 'text', 'vision'].map((v) => ({ label: VISION[v](), on: m.visionMode === v, run: () => invoke('set_vision', { name: m.name, mode: v }) }))]);
  let action;
  if (loading) action = h('div.spinner');
  else if (s) action = h('button.btn', { onclick: () => invoke('unload_model', { name: m.name }) }, L('降ろす', 'Unload'));
  else
    action = h('button.btn.primary', {
      disabled: S.loadingName != null || !m.fits,
      title: m.fits ? '' : L('モデルに使うメモリの上限より大きいです', 'Larger than the memory limit for models'),
      onclick: () => invoke('load_model', { name: m.name }),
    }, L('使う', 'Use'));
  return h('div.line.model-row', h('span.dot', { style: { background: dot } }),
    h('div.lbl', h('div.nm', { title: m.name }, m.name), h('div.meta', meta)), more, action);
}

// MARK: 設定

const TABS = [
  ['general', 'gear', () => L('一般', 'General')],
  ['protection', 'shield', () => L('保護', 'Protection')],
  ['models', 'cube', () => L('モデル', 'Models')],
  ['memory', 'box', () => L('メモリ', 'Memory')],
  ['chat', 'chats', () => L('会話', 'Chat')],
  ['library', 'stack', () => L('資料', 'Library')],
  ['agent', 'wrench', () => L('エージェント', 'Agent')],
  ['skills', 'book', () => L('スキル', 'Skills')],
  ['schedule', 'clock', () => L('定期実行', 'Schedules')],
  ['web', 'globe', () => 'Web'],
  ['api', 'plug', () => 'API'],
  ['cli', 'terminal', () => 'CLI'],
];

function openSettings() {
  let tab = S.settingsTab || 'general';
  if (tab === 'memory') invoke('memory_refresh');
  if (tab === 'skills') invoke('refresh_skills');
  const tabs = h('div.tabs');
  const body = h('div.form');
  const cliState = { installed: undefined, message: null };
  const draw = () => {
    const keep = body.scrollTop;
    tabs.replaceChildren(...TABS.map(([id, ic, title]) => h('button' + (id === tab ? '.on' : ''), { onclick: () => {
      tab = id;
      invoke('set_settings_tab', { tab: id });
      if (id === 'memory') invoke('memory_refresh');
      if (id === 'skills') invoke('refresh_skills');
      key = '';
      body.scrollTop = 0;
      sheetRender();
    } }, icon(ic), title())));
    const pane = PANES[tab](cliState, draw);
    body.replaceChildren(...pane);
    body.scrollTop = keep;
  };
  const restore = h('div.foot',
    h('span.caption', L('初めの設定はおすすめの値です。', 'The first settings are the recommended values.')), h('span.spacer'),
    h('button.btn', { onclick: () => invoke('reset_section', { section: tab }) }, L('おすすめに戻す', 'Restore recommended')),
    h('button.btn.primary', { onclick: () => close() }, L('完了', 'Done')));
  const box = h('div.sheet.settings', tabs, body, restore);
  let key = '';
  sheetRender = () => {
    // 打っている途中の入力は描き直さない
    if (box.contains(document.activeElement) && document.activeElement.matches('input[type=text], input[type=password], input[type=number], textarea')) return;
    const k = JSON.stringify([tab, S.config, S.reclaim, S.keys, S.memoryItems, S.mcpProblems, S.skills, S.serverOn, S.limits, S.chatModel, S.update, S.checkingUpdate, S.updateReady, S.updateDownloading, tab === 'library' && [S.library, S.download], S.models.map((m) => m.name), S.loaded.map((m) => m.name), cliState]);
    if (k !== key) {
      key = k;
      draw();
    }
  };
  const close = sheet(box, { onClose: () => (sheetRender = null) });
  sheetRender();
}

const PANES = {
  library() {
    const lib = S.library, folders = S.config.library.folders, d = S.download, sum = lib.summary;
    return [
      lib.ready ? null : section(L('準備', 'Set up'), [
        note(L('資料を探すために、小さな埋め込みのモデル（0.6 GB）を使います。計算はこの PC の中だけで行います。', 'Searching your documents uses a small embedding model (0.6 GB). Everything runs on this PC.')),
        line(d ? d.model : '', d ? h('span.val.digits', Math.round(d.progress * 100) + '%') : h('button.btn.primary', { onclick: () => invoke('start_download', { repo: lib.suggested }) }, L('モデルをダウンロード', 'Download Model'))),
      ]),
      section(L('資料のフォルダ', 'Document folders'), [
        ...folders.map((f) => line(h('span', { style: { display: 'flex', gap: '6px', alignItems: 'center' } }, icon('folder'), tilde(f)),
          h('button.link-btn', { title: L('外す', 'Remove'), onclick: () => setConfig((c) => (c.library.folders = c.library.folders.filter((x) => x !== f))) }, icon('minus')))),
        line('', h('button.btn', { onclick: async () => {
          const f = await chooseFolder(L('会話で答えに使う資料のフォルダ', 'A folder of documents to answer from'));
          if (f && !S.config.library.folders.includes(f)) setConfig((c) => c.library.folders.push(f));
        } }, L('フォルダを足す…', 'Add folder…'))),
        note(L('ここに足すと、会話で「資料」の中身をたずねたときに、AI が合う部分を探し、ファイルの名前を添えて答えます。文・PDF・Word（docx）・表（CSV）・Web ページ・プログラムを読みます。写真だけの PDF と、隠しファイルは読みません。',
          'Ask about these documents in a chat, and the AI finds the matching passages and answers with the file names. It reads text, PDF, Word (docx), CSV, web pages and code, but not scanned PDFs or hidden files.')),
      ]),
      section(L('索引', 'Index'), [
        line(L('読み込んだ資料', 'Documents read'), h('span.val.digits', L(`${sum.files} 件・${sum.passages} 区切り`, `${sum.files} files, ${sum.passages} passages`))),
        lib.progress
          ? line(L(`読み込んでいます　${lib.progress[0]} / ${lib.progress[1]}`, `Reading  ${lib.progress[0]} / ${lib.progress[1]}`), h('button.btn', { onclick: () => invoke('stop_library') }, L('中止', 'Cancel')))
          : line('', h('button.btn', { disabled: !folders.length || !lib.ready, onclick: () => invoke('refresh_library') }, L('今すぐ読み込む', 'Update Now'))),
        lib.problem ? h('div.line.c-pink.selectable', lib.problem) : null,
        sum.skipped.length ? h('details.disclose', { style: { padding: '9px 12px' } }, h('summary', icon('chevron-right', 'chev'), L(`読めなかったファイル（${sum.skipped.length}）`, `Files that could not be read (${sum.skipped.length})`)),
          h('div.caption.selectable', sum.skipped.slice(0, 50).map((n) => h('div', n)))) : null,
        note(L('会話で探すときに、変わったファイルだけを自動で読み直します。索引はこの PC の中だけに置き、フォルダを外して読み込み直すと消えます。',
          'Changed files are read again automatically when the AI searches. The index stays on this PC, and removed folders leave it at the next update.')),
      ]),
    ];
  },
  memory() {
    const m = S.config.memory;
    const r = S.reclaim || { candidates: [], log: [] };
    const mins = [5, 10, 15, 30, 60, 120, 240];
    if (!mins.includes(m.idleMinutes)) mins.push(m.idleMinutes);
    const kind = (c) => c.kind === 'registered' ? L('閉じてよい一覧', 'Allowed list')
      : c.kind === 'idleApp' ? L(`しばらく使っていないアプリ（${c.idleMinutes} 分）`, `Unused app (${c.idleMinutes} min)`)
      : L('アプリ（画面から閉じるときだけ）', 'App (closed only by hand)');
    const free = S.reading.availableGB;
    const rows = r.candidates.length ? r.candidates.map((c) => line(
      h('div', h('div', c.name), h('div.caption', kind(c))),
      h('span.val.digits', c.gb.toFixed(1) + ' GB'),
      c.kind !== 'registered' ? h('button.btn', { title: L('閉じてよい一覧に入れる', 'Add to the allowed list'), onclick: () => invoke('memory_allow', { pid: c.pid }) }, L('一覧に入れる', 'Allow')) : null,
      h('button.btn', { title: L('閉じない一覧に入れる', 'Add to the never-close list'), onclick: () => invoke('memory_never', { pid: c.pid }) }, L('守る', 'Keep')),
      h('button.btn', { onclick: () => invoke('memory_close', { pid: c.pid }) }, L('閉じる', 'Close')),
    )) : [note(L('閉じられるものはありません。', 'Nothing can be closed.'))];
    const ruleText = (x) => [x.appId, x.process, x.arguments, x.pidFile].filter((v) => v).join(' · ');
    return [
      section(L('自動で空ける', 'Free memory automatically'), [
        line(L('モデルを読み込むメモリが足りないとき、閉じてよい一覧のものを閉じる', 'When a model needs more memory, close the items you allowed'), toggle(m.autoReclaim, (v) => setConfig((c) => (c.memory.autoReclaim = v)))),
        line(L('しばらく使っていないアプリにも、終了を頼む', 'Also ask apps you have not used for a while to quit'), toggle(m.quitIdleApps, (v) => setConfig((c) => (c.memory.quitIdleApps = v)), !m.autoReclaim)),
        line(L('使っていないとみなす', 'Unused after'), select(m.idleMinutes, mins.map((n) => [n, L(`${n} 分`, `${n} min`)]), (v) => setConfig((c) => (c.memory.idleMinutes = +v)), !m.quitIdleApps)),
        note(L('Windows のもの・いま前に出ているアプリ・ほかの利用者やサービスのもの・lisorizon 自身・閉じない一覧のものは、閉じません。アプリには窓を閉じるよう頼みます（保存していない書類があれば、アプリがたずねます）。長く使っていないものから順に頼み、音を出している・計算しているなど、裏で働いているアプリには頼みません。閉じたときは通知でお知らせします。',
          'lisorizon never closes Windows components, the app in front, other users\' or service processes, itself, or anything on the never-close list. Apps are asked to close their windows (they ask about unsaved documents), longest unused first; apps working in the background (playing sound, computing) are left alone. You get a notification when something is closed.')),
      ]),
      section(L('いま閉じられるもの', 'Can be closed now'), [
        line(L('空いているメモリ', 'Free memory'), h('span.val.digits', free != null ? free.toFixed(1) + ' GB' : '–')),
        ...rows,
        line('', h('button.btn', { disabled: !r.candidates.some((c) => c.kind === 'registered'), onclick: () => invoke('memory_close_registered') }, L('登録したものを閉じる', 'Close allowed items')),
          h('button.btn', { onclick: () => invoke('memory_refresh') }, L('更新', 'Refresh'))),
      ]),
      section(L('閉じてよい一覧', 'Allowed to close'), [
        ...(m.registered.length ? m.registered.map((x, i) => line(h('div', h('div', x.name), h('div.caption.mono', ruleText(x))),
          h('button.btn', { onclick: () => setConfig((c) => c.memory.registered.splice(i, 1)) }, L('外す', 'Remove'))))
          : [note(L('まだありません。上の一覧の「一覧に入れる」で足せます。', 'Nothing yet. Use Allow in the list above.'))]),
        note(L('ここにあるものは、自動でも、つないだアプリの API の頼み（POST /api/v1/memory/reclaim）でも閉じます。窓を閉じるよう頼み、止まらなければ強制終了します。API からは、ここにないものは閉じられません。Windows では起動のときの引数では見分けられないので、場所か pid ファイルで登録してください。',
          'Items here are closed automatically and on API requests (POST /api/v1/memory/reclaim). They are asked to close and force-quit if they do not stop. The API cannot close anything that is not on this list. On Windows, items cannot be matched by their command-line arguments; use the path or a pid file.')),
      ]),
      section(L('閉じない一覧', 'Never close'), m.protected.map((p, i) => line(h('span.mono', p),
        h('button.btn', { onclick: () => setConfig((c) => c.memory.protected.splice(i, 1)) }, L('外す', 'Remove'))))),
      r.log.length ? section(L('記録', 'Recent'), r.log.map((x) => h('div.line', h('div.caption', x)))) : null,
    ].filter((x) => x);
  },

  general() {
    const g = S.config.general;
    return [
      section(L('動かし方', 'Running'), [
        line(L('窓を閉じても通知領域で動き続ける', 'Keep running in the notification area after closing the window'), toggle(g.keepRunning, (v) => setConfig((c) => (c.general.keepRunning = v)))),
        line(L('サインインしたら、窓を出さずに API を始める', 'At sign-in, start the API without opening a window'), toggle(g.openAtLogin, (v) => setConfig((c) => (c.general.openAtLogin = v)))),
        note(L('次のサインインから効きます。アプリを別の場所に動かしたら、一度このアプリを開いてください。', 'Takes effect from the next sign-in. If you move the app, open it once.')),
      ]),
      section(L('アップデート', 'Updates'), [
        line(L('新しい版が出たら知らせる', 'Notify me when a new version is available'), toggle(g.checkUpdates, (v) => setConfig((c) => (c.general.checkUpdates = v)))),
        line(L('新しい版を自動で入れる', 'Install new versions automatically'), toggle(g.autoUpdate, (v) => setConfig((c) => (c.general.autoUpdate = v)))),
        note(S.canAutoUpdate
          ? L('新しい版を取ってきて、アプリを終了したときに入れます。設定・会話・モデルはそのまま残ります。', 'New versions are downloaded and installed when you quit the app. Settings, conversations and models stay.')
          : L('インストーラーで入れたアプリだけが、自動で入れ替わります。', 'Only an app installed with the installer updates itself.')),
        line(h('span.secondary', L(`いまの版：${S.version}`, `Current version: ${S.version}`)),
          S.checkingUpdate || S.updateDownloading ? h('div.spinner') : null,
          S.updateReady
            ? h('button.btn.primary', { onclick: () => invoke('install_update') }, L(`再起動して ${S.update.version} に`, `Restart to ${S.update.version}`))
            : S.update && !S.updateDownloading ? h('button.btn', { onclick: () => invoke('open_release') }, L(`${S.update.version} を入手…`, `Get ${S.update.version}…`)) : null,
          h('button.btn', { disabled: S.checkingUpdate, onclick: () => invoke('check_updates') }, L('今すぐ確かめる', 'Check Now'))),
        note(L('1 日に 1 回、GitHub に最新の版を問い合わせます。送るのはアプリの名前と版だけです。インストーラーは GitHub から取り、GitHub が示す SHA-256 と合うものだけを入れます。',
          'Once a day, the app asks GitHub for the latest version. It sends only the app\'s name and version. The installer comes from GitHub and is used only if it matches the SHA-256 GitHub reports.')),
      ]),
      section(L('設定のファイル', 'Settings file'), [
        line(L('場所', 'Location'), h('span.val.mono.selectable', { style: { fontSize: '11.5px' }, title: S.configPath }, S.configPath)),
        note(L('アプリと CLI（lisorizon）は同じ設定を使います。どちらで変えても、もう一方に効きます。', 'The app and the CLI (lisorizon) share these settings. A change in one applies to the other.')),
        line('', h('button.btn', { onclick: () => invoke('reveal', { what: 'config' }) }, L('エクスプローラーで見る', 'Show in Explorer'))),
      ]),
      section(L('言葉', 'Language'), [note(L('画面の言葉は、Windows の表示言語に合わせて日本語か英語になります。', 'The app uses Japanese or English, following your Windows display language.'))]),
      section(null, [line(L('ライセンス', 'Licenses'), h('button.btn', { onclick: () => openLicenses() }, L('見る…', 'View…')))]),
    ];
  },

  protection() {
    const s = S.protection;
    return [
      section(L('保護の強さ', 'Protection level'), [
        h('div.line', h('div.radio', Object.keys(LEVEL).map((k) =>
          h('label', h('input', { type: 'radio', name: 'level', checked: S.config.protection.level === k, onchange: () => setConfig((c) => (c.protection.level = k)) }), LEVEL[k]())))),
        line(L('遅くし始める', 'Starts slowing'), h('span.val.digits', Math.round(s.start_c) + '℃')),
        line(L('一番遅くする', 'Slowest at'), h('span.val.digits', Math.round(s.slowest_c) + '℃')),
        line(L('止める', 'Pauses at'), h('span.val.digits', Math.round(s.halt_c) + '℃')),
        line(L('スワップで止める', 'Pauses at swap'), h('span.val.digits', s.swap_halt_gb.toFixed(0) + ' GB')),
        line(L('電池で止める', 'Pauses on battery below'), h('span.val.digits', s.battery_floor_percent + '%')),
        note(L('最低限の保護は切れません。長い会話やエージェントの作業でも、熱やスワップが増えれば速さを落とし、止めます。温度を読めない PC では、Windows が知らせる熱の制限とメモリ・スワップで守ります。',
          "Basic protection can't be turned off. Even during long chats and agent work, the AI slows down or pauses when heat or swap rises. On PCs whose temperature can't be read, Windows' thermal throttling signal, memory and swap are used.")),
      ]),
    ];
  },

  models() {
    const m = S.config.models;
    const mins = [5, 10, 15, 30, 60, 120];
    if (!mins.includes(m.unloadAfterMinutes)) mins.push(m.unloadAfterMinutes);
    const opts = [];
    for (let p = 50; p <= 85; p += 5) opts.push([p, L(`${p}%（${Math.round((S.memoryGB * p) / 100)} GB）`, `${p}% (${Math.round((S.memoryGB * p) / 100)} GB)`)]);
    return [
      section(L('モデル', 'Models'), [
        line(L('モデルに使うメモリ', 'Memory for models'), select(m.memoryPercent, opts, (v) => setConfig((c) => (c.models.memoryPercent = +v)))),
        note(L('読み込むモデルと会話の記憶の合計の上限です。この中でも、ほかのアプリが使っていて空きが足りないときは読み込みません。', "The upper limit for loaded models and conversation memory. Even within it, a model isn't loaded when other apps leave too little free memory.")),
        line(L('使っていないモデルを降ろす', 'Unload unused models after'), select(m.unloadAfterMinutes, mins.map((n) => [n, L(`${n} 分後`, `${n} min`)]), (v) => setConfig((c) => (c.models.unloadAfterMinutes = +v)))),
        note(L('PC のメモリが足りなくなりそうなときや、スワップへ書き出し始めたときは、時間を待たずにすぐ降ろします。次に送ると読み込み直します。', 'When your PC runs low on memory or starts writing to swap, models are unloaded right away. They load again when you send the next message.')),
        line(L('GPU で動かす（Vulkan）', 'Run on the GPU (Vulkan)'), toggle(m.gpu, (v) => setConfig((c) => (c.models.gpu = v)))),
        note(L('Intel Arc・NVIDIA・AMD の GPU で速く動きます。うまく動かないときはオフにすると CPU で動きます（次に読み込むときから）。', 'Runs faster on Intel Arc, NVIDIA and AMD GPUs. Turn it off to use the CPU if something goes wrong (from the next load).')),
        line(L('モデルのフォルダ', 'Model folder'), h('span.val', { title: S.folder }, tilde(S.folder)),
          h('button.btn', { onclick: async () => {
            const f = await chooseFolder(L('モデルのフォルダを選んでください', 'Choose the model folder'));
            if (f) setConfig((c) => (c.models.folder = f));
          } }, L('選ぶ…', 'Choose…'))),
      ]),
    ];
  },

  chat() {
    const c0 = S.config.chat;
    const sizes = [4096, 8192, 16384, 24576, 32768, 49152, 65536, 98304, 131072];
    const temp = h('span.digits', { style: { width: '30px' } }, c0.temperature.toFixed(1));
    const slider = h('input', { type: 'range', min: 0, max: 1.5, step: 0.1, value: c0.temperature });
    slider.oninput = () => (temp.textContent = (+slider.value).toFixed(1));
    slider.onchange = () => setConfig((c) => (c.chat.temperature = +slider.value));
    const instr = h('textarea.field', { value: c0.instructions, placeholder: '' });
    instr.addEventListener('change', () => setConfig((c) => (c.chat.instructions = instr.value)));
    return [
      section(L('会話の長さの上限', 'Conversation length limit'), [
        h('div.line', h('div.radio',
          h('label', h('input', { type: 'radio', name: 'cm', checked: c0.contextMode === 'auto', onchange: () => setConfig((c) => (c.chat.contextMode = 'auto')) }), L('自動：メモリとモデルから決める（おすすめ）', 'Automatic: from memory and the model (recommended)')),
          h('label', h('input', { type: 'radio', name: 'cm', checked: c0.contextMode === 'manual', onchange: () => setConfig((c) => (c.chat.contextMode = 'manual')) }), L('自分で決める', 'Set it myself')))),
        c0.contextMode === 'manual' ? line(L('上限（字句）', 'Limit (tokens)'), select(c0.contextTokens, sizes.map((n) => [n, n / 1024 + 'k']), (v) => setConfig((c) => (c.chat.contextTokens = +v)))) : null,
        c0.contextMode === 'manual' ? line(L('作業モードやほかのアプリからの頼みでは、メモリの上限まで大きくする', 'Grow to the memory limit for work mode and API requests'), toggle(c0.growForWork, (v) => setConfig((c) => (c.chat.growForWork = v)))) : null,
        S.limits && S.chatModel ? line(L(`いまの上限（${S.chatModel}）`, `Current limit (${S.chatModel})`), h('span.val', L(`ふつう ${Math.round(S.limits.chat / 1024)}k ・作業 ${Math.round(S.limits.work / 1024)}k`, `chat ${Math.round(S.limits.chat / 1024)}k · work ${Math.round(S.limits.work / 1024)}k`))) : null,
        note(L('自動では、ふつうの会話は 32k まで、作業はメモリの許すかぎり大きくします。メモリの上限を超える値は使いません。', 'Automatic uses up to 32k for chats and as much as memory allows for work. Values over the memory limit are never used.')),
        line(L('上限に近づいたら、それまでの会話を要約して縮める', 'Summarize earlier messages near the limit'), toggle(c0.autoCompact, (v) => setConfig((c) => (c.chat.autoCompact = v)))),
      ]),
      section(L('返事', 'Replies'), [
        line(L('返事の長さの上限', 'Reply length limit'), select(c0.maxOutputTokens, [1024, 2048, 4096, 8192].map((n) => [n, String(n)]), (v) => setConfig((c) => (c.chat.maxOutputTokens = +v)))),
        line(L('ゆらぎ（temperature）', 'Temperature'), slider, temp),
      ]),
      section(L('自分への指示', 'Custom instructions'), [h('div.line.col', instr), note(L('いつも AI に渡します。例：「日本語で短く答えて」「私は小学校の先生です」', 'Always given to the AI. For example: "Answer briefly" or "I\'m a teacher."'))]),
      section(L('覚えておくこと', 'Memory'), [
        line(L('覚えておくことを使う', 'Use memory'), toggle(c0.memory, (v) => setConfig((c) => (c.chat.memory = v)))),
        note(L('AI が覚えたいときは、毎回あなたにたずねます。覚えたことは次の会話から使います。', 'The AI asks you every time before saving something. Saved items are used in later chats.')),
        ...S.memoryItems.map((m) => line(h('span.selectable', m.text), h('button.link-btn', { title: L('消す', 'Delete'), onclick: () => invoke('forget', { id: m.id }) }, icon('trash')))),
        S.memoryItems.length ? line('', h('button.btn.danger', { onclick: () => invoke('forget_all') }, L('すべて忘れる', 'Forget everything'))) : note(L('まだ何も覚えていません。', 'Nothing saved yet.')),
      ]),
      section(L('会話の保存', 'History'), [
        line(L('会話を保存する', 'Save conversations'), toggle(c0.saveHistory, (v) => setConfig((c) => (c.chat.saveHistory = v)))),
        line('', h('button.btn', { onclick: () => invoke('reveal', { what: 'conversations' }) }, L('保存した会話をエクスプローラーで見る', 'Show saved chats in Explorer'))),
      ]),
    ];
  },

  agent() {
    const a = S.config.agent;
    const tools = h('details.disclose', { style: { padding: '9px 12px' } },
      h('summary', icon('chevron-right', 'chev'), L('道具ごとのオン・オフ', 'Turn tools on or off')),
      h('div', { style: { display: 'flex', flexDirection: 'column', gap: '8px', paddingTop: '10px', color: 'var(--text)' } },
        S.tools.map((t) => h('div', { style: { display: 'flex', alignItems: 'center' } }, h('span', { style: { flex: 1 } }, L(t.ja, t.en)),
          toggle(a.enabled[t.name] !== false, (v) => setConfig((c) => {
            if (v) delete c.agent.enabled[t.name];
            else c.agent.enabled[t.name] = false;
          }))))));
    tools.open = !!openSettings.toolsOpen;
    tools.addEventListener('toggle', () => (openSettings.toolsOpen = tools.open));
    return [
      section(L('道具', 'Tools'), [
        line(L('会話で道具を使う', 'Use tools in chats'), toggle(a.tools, (v) => setConfig((c) => (c.agent.tools = v)))),
        line(L('許す範囲', 'Approval'), select(a.approval, Object.keys(APPROVAL).map((k) => [k, APPROVAL[k]()]), (v) => setConfig((c) => (c.agent.approval = v)))),
        note(L('読むだけの道具はたずねずに使います。「覚える」はいつもたずねます。', 'Read-only tools run without asking. Remembering always asks.')),
        tools,
      ]),
      section(L('ふだんの会話で使ってよいフォルダ', 'Folders for everyday chats'), [
        ...a.folders.map((f) => line(h('span', { style: { display: 'flex', gap: '6px', alignItems: 'center' } }, icon('folder'), tilde(f)),
          h('button.link-btn', { title: L('外す', 'Remove'), onclick: () => setConfig((c) => (c.agent.folders = c.agent.folders.filter((x) => x !== f))) }, icon('minus')))),
        line('', h('button.btn', { onclick: async () => {
          const f = await chooseFolder(L('AI が読んだり整理したりしてよいフォルダ', 'A folder the AI may read and organize'));
          if (f && !S.config.agent.folders.includes(f)) setConfig((c) => c.agent.folders.push(f));
        } }, L('フォルダを足す…', 'Add folder…'))),
        note(L('AI はここに足したフォルダの中だけを読み、整理できます。作業モードでは、会話ごとに選んだ作業フォルダを使います。', 'The AI can read and organize only inside these folders. Work mode uses the folder chosen for each session.')),
      ]),
      section(L('作業モードのコマンド', 'Commands in work mode'), [
        line(L('コマンドにネットを使わせる', 'Let commands use the network'), toggle(a.commandNetwork, (v) => setConfig((c) => (c.agent.commandNetwork = v)))),
        line(L(`時間の上限：${a.commandTimeout} 秒`, `Time limit: ${a.commandTimeout} s`), stepper(a.commandTimeout, 10, 1800, 10, (v) => setConfig((c) => (c.agent.commandTimeout = v)))),
        line(L(`1 回の頼みで道具を使える回数：${a.maxSteps}`, `Tool steps per request: ${a.maxSteps}`), stepper(a.maxSteps, 1, 100, 1, (v) => setConfig((c) => (c.agent.maxSteps = v)))),
        note(L('コマンドは囲い（Windows の AppContainer）の中で PowerShell として動き、書き込めるのは作業フォルダと一時フォルダだけです。', 'Commands run as PowerShell inside a Windows AppContainer sandbox and can write only to the work folder and temporary folders.')),
      ]),
      section(L('MCP（外の道具）', 'MCP (external tools)'), [
        ...a.mcp.map((s, i) => h('div.line',
          h('div.lbl', h('div', s.name, s.url ? h('span.badge', 'HTTP') : null,
            Object.keys(s.env || {}).length ? h('span.badge', L(`環境変数 ${Object.keys(s.env).length}`, `${Object.keys(s.env).length} env`)) : null,
            Object.keys(s.headers || {}).length ? h('span.badge', L(`見出し ${Object.keys(s.headers).length}`, `${Object.keys(s.headers).length} headers`)) : null),
            h('div.mono.caption', { style: { whiteSpace: 'nowrap', overflow: 'hidden', textOverflow: 'ellipsis' } }, s.url || [s.command, ...s.args].join(' ')),
            S.mcpProblems[s.name] ? h('div.caption.c-pink', S.mcpProblems[s.name]) : null),
          toggle(s.enabled, (v) => setConfig((c) => (c.agent.mcp[i].enabled = v))),
          h('button.link-btn', { title: L('直す', 'Edit'), onclick: () => mcpDialog(i) }, icon('pencil')),
          h('button.link-btn', { title: L('消す', 'Delete'), onclick: () => setConfig((c) => c.agent.mcp.splice(i, 1)) }, icon('trash')))),
        h('div.line', { style: { justifyContent: 'flex-end' } }, h('button.btn', { onclick: () => mcpDialog(-1) }, L('MCP を足す…', 'Add MCP server…'))),
        note(L('MCP のプログラムは、あなたの PC で囲いなしに動きます。HTTP の MCP には、AI が道具に渡す内容が送られます。信頼できるものだけを足してください。読むだけと示された道具以外は、使う前にたずねます。', 'MCP programs run on your PC without a sandbox, and HTTP MCP servers receive what the AI passes to their tools. Add only ones you trust. Tools not marked read-only ask before use.')),
      ]),
      section(L('フック', 'Hooks'), [
        ...(a.hooks || []).map((k, i) => h('div.line',
          h('div.lbl', h('div', HOOK_EVENT[k.event](), k.event !== 'stop' && k.tools && k.tools !== '*' ? h('span.badge', k.tools) : null),
            h('div.mono.caption', { style: { whiteSpace: 'nowrap', overflow: 'hidden', textOverflow: 'ellipsis' } }, k.command)),
          toggle(k.enabled, (v) => setConfig((c) => (c.agent.hooks[i].enabled = v))),
          h('button.link-btn', { title: L('直す', 'Edit'), onclick: () => hookDialog(i) }, icon('pencil')),
          h('button.link-btn', { title: L('消す', 'Delete'), onclick: () => setConfig((c) => c.agent.hooks.splice(i, 1)) }, icon('trash')))),
        h('div.line', { style: { justifyContent: 'flex-end' } }, h('button.btn', { onclick: () => hookDialog(-1) }, L('フックを足す…', 'Add hook…'))),
        note(L('フックは、道具を使う前・後や返事のあとに、あなたが決めた PowerShell のコマンドを囲いなしで動かします。何が起きたかは標準入力に JSON で渡します。道具の前のフックが終了コード 2 で終わると、その道具は使わず、標準エラーの文を AI に伝えます。', 'Hooks run your own PowerShell commands, outside the sandbox, before or after a tool or when a reply ends. Details arrive as JSON on standard input. If a before-tool hook exits with code 2, the tool is not used and its standard error is told to the AI.')),
      ]),
    ];
  },

  skills() {
    const a = S.config.agent;
    const rows = S.skills.map((k) => h('div.line',
      h('div.lbl',
        h('div', '/' + k.name,
          k.source === 'workspace' ? h('span.badge', L('作業フォルダ', 'Work folder')) : null,
          k.hasScripts ? h('span.badge', { title: L('スクリプトは作業モードで、たずねてから動かします', 'Scripts run only in work mode, after asking') }, L('スクリプトあり', 'Has scripts')) : null),
        h('div.caption', k.description || L('（説明なし）', '(No description)'))),
      toggle(k.enabled, (v) => setConfig((c) => {
        if (v) delete c.agent.skills[k.name];
        else c.agent.skills[k.name] = false;
      })),
      h('button.link-btn', { title: L('フォルダを開く', 'Open folder'), onclick: () => invoke('reveal_skill', { name: k.name }) }, icon('folder')),
      k.source === 'user' ? h('button.link-btn', { title: L('消す', 'Delete'), onclick: () => alertBox(L(`スキル「${k.name}」を消しますか？`, `Delete the skill “${k.name}”?`), L('フォルダごと消えます。', 'Its folder is deleted.'), [
        { label: L('消す', 'Delete'), danger: true, run: () => invoke('delete_skill', { name: k.name }) },
        { label: L('やめる', 'Cancel'), cancel: true },
      ]) }, icon('trash')) : null));
    return [
      section(L('スキル', 'Skills'), [
        ...(rows.length ? rows : [h('div.line', h('div.secondary', L('スキルはまだありません。', 'No skills yet.')))]),
        h('div.line', { style: { gap: '8px', justifyContent: 'flex-end' } },
          h('button.btn', { onclick: () => newSkill() }, L('新しく作る…', 'Create…')),
          h('button.btn', { onclick: async () => {
            const r = await T.dialog.open({ directory: false, multiple: false, title: L('スキル（.zip か SKILL.md）', 'A skill (.zip or SKILL.md)'), filters: [{ name: L('スキル', 'Skill'), extensions: ['zip', 'skill', 'md'] }] });
            if (typeof r === 'string') invoke('import_skill', { path: r });
          } }, L('zip・SKILL.md から入れる…', 'Add from zip or SKILL.md…')),
          h('button.btn', { onclick: async () => {
            const f = await chooseFolder(L('スキルのフォルダ（SKILL.md があるところ）', 'A skill folder (with SKILL.md)'));
            if (f) invoke('import_skill', { path: f });
          } }, L('フォルダから入れる…', 'Add from folder…')),
          h('button.btn', { onclick: () => invoke('reveal_skill', {}) }, L('置き場所を開く', 'Open skills folder'))),
        note(L('スキルは AI への手順書（SKILL.md）です。Claude のスキルと同じ形なので、そのまま入れられます。AI は頼みに合うスキルを自分で読みます。入力欄で「/名前」と打つと、はっきり呼べます。', 'Skills are step-by-step guides for the AI (SKILL.md), in the same format as Claude skills. The AI reads a matching skill by itself, or type “/name” in the message box to call one directly.')),
        note(L('作業モードでは、作業フォルダの .lisorizon/skills と .claude/skills にあるスキルも使います。スキルの中身は AI への指示になるので、信頼できるものだけを入れてください。', 'In work mode, skills in the work folder’s .lisorizon/skills and .claude/skills are used too. A skill’s text becomes instructions for the AI, so add only skills you trust.')),
        !a.tools ? note(L('いまは「会話で道具を使う」がオフなので、AI は自分でスキルを読みません。「/名前」では使えます。', 'Tools are off, so the AI won’t read skills by itself. “/name” still works.')) : null,
      ]),
    ];
  },

  schedule() {
    const list = S.config.schedules || [];
    const dayNames = DAYS();
    return [
      section(L('定期実行', 'Schedules'), [
        ...(list.length ? list.map((s, i) => h('div.line',
          h('div.lbl', h('div', s.name, h('span.badge', s.time + ' ' + (s.days && s.days.length ? s.days.map((d) => dayNames[d]).join('') : L('毎日', 'every day'))), s.mode === 'work' ? h('span.badge', L('作業', 'Work')) : null),
            h('div.caption', { style: { whiteSpace: 'nowrap', overflow: 'hidden', textOverflow: 'ellipsis' } }, s.prompt)),
          h('button.btn', { title: L('今すぐ動かして試す', 'Run now to try it'), onclick: () => invoke('run_schedule_now', { id: s.id }) }, L('試す', 'Run now')),
          toggle(s.enabled, (v) => setConfig((c) => (c.schedules[i].enabled = v))),
          h('button.link-btn', { title: L('直す', 'Edit'), onclick: () => scheduleDialog(i) }, icon('pencil')),
          h('button.link-btn', { title: L('消す', 'Delete'), onclick: () => setConfig((c) => c.schedules.splice(i, 1)) }, icon('trash'))))
          : [h('div.line', h('div.secondary', L('まだありません。', 'None yet.')))]),
        h('div.line', { style: { justifyContent: 'flex-end' } }, h('button.btn', { onclick: () => scheduleDialog(-1) }, L('足す…', 'Add…'))),
        note(L('決まった時刻に、新しい会話で AI に頼みます。結果は会話の一覧に残り、通知でも知らせます。アプリが動いているあいだだけ動きます（時刻から 1 時間以内にアプリを開けば、そのときに動きます）。', 'At the set time, the AI gets your request in a new chat. The result is kept in your chats and shown in a notification. Schedules run only while the app is running (if you open it within an hour of the time, it runs then).')),
        note(L('見ている人がいないので、たずねる必要のある道具（ファイルの書き換えなど）は使いません。「許す範囲」を自動にしたものは使います。モデルは読み込んであるものを使います。', 'Nobody is watching, so tools that need your approval are not used; ones allowed automatically by your approval setting are. A loaded model is used.')),
      ]),
    ];
  },

  web() {
    const w = S.config.web;
    return [
      section(L('Web で調べる', 'Web search'), [
        line(L('AI に Web で調べさせる', 'Let the AI search the web'), toggle(w.enabled, (v) => setConfig((c) => (c.web.enabled = v)))),
        note(L('オンにすると、調べる言葉と開くページの住所が PC の外（検索のサービスや Web のサイト）に送られます。AI のモデル自体はこの PC で動いたままです。', 'When on, search words and page addresses are sent outside your PC (to the search service and websites). The AI model itself still runs on this PC.')),
        line(L('検索に使うところ', 'Search service'), select(w.provider, [['duckduckgo', 'DuckDuckGo'], ['brave', 'Brave Search API'], ['searxng', 'SearXNG']], (v) => setConfig((c) => (c.web.provider = v)), !w.enabled)),
        w.provider === 'brave' ? line(L('Brave Search の API キー', 'Brave Search API key'), textField(w.braveKey, '', (v) => setConfig((c) => (c.web.braveKey = v)), { secret: true, style: { width: '260px' } })) : null,
        w.provider === 'searxng' ? line(L('SearXNG の住所', 'SearXNG address'), textField(w.searxngURL, 'http://192.168.1.10:8080', (v) => setConfig((c) => (c.web.searxngURL = v)), { style: { width: '260px' } })) : null,
        note(L('AI はこの PC の中や家のネットワークの機械のページは開けません（API を外から動かされないため）。', "The AI can't open pages on this PC or your local network, so it can't be used to reach the API.")),
      ]),
    ];
  },

  api() {
    const api = S.config.api;
    const port = h('input', { type: 'number', min: 1024, max: 65535, value: api.port, disabled: S.serverOn, style: { width: '90px' } });
    port.addEventListener('change', () => {
      const p = +port.value;
      if (p >= 1024 && p <= 65535) setConfig((c) => (c.api.port = p));
    });
    const keyName = textField('', L('アプリの名前', 'App name'), () => {}, { style: { flex: 1 } });
    let pr = 'normal', manage = false;
    const prSel = select(pr, Object.keys(PRIORITY).map((k) => [k, PRIORITY[k]()]), (v) => (pr = v));
    const manageBox = h('label', { style: { display: 'flex', gap: '5px', alignItems: 'center' }, title: L('モデルの読み込み・降ろす・ダウンロードを頼める', 'Can load, unload and download models') },
      h('input', { type: 'checkbox', onchange: (e) => (manage = e.target.checked) }), L('管理', 'Manage'));
    return [
      section(L('つなぎ方', 'Connection'), [
        line(L('ほかのアプリから使う', 'Allow other apps'), toggle(S.serverOn, (v) => invoke('toggle_server', { on: v }))),
        S.serverOn ? line(L('住所', 'Address'), h('span.val.mono.selectable', `http://127.0.0.1:${S.port}/v1`)) : null,
        line(L('ポート', 'Port'), S.serverOn ? h('span.caption', L('変えるときは API を止めてください。', 'Turn the API off to change it.')) : null, port),
        note(L('この PC の中（127.0.0.1）だけで受けます。ほかの機械からは使えません。', "Only this PC (127.0.0.1) can connect. Other devices can't.")),
        line(L('頼みに書かれた名前でモデルを読み込む', 'Load models by the name in the request'), toggle(api.autoLoad, (v) => setConfig((c) => (c.api.autoLoad = v)))),
        note(L('オンなら、アプリが "model" に書いたモデルを読み込みます。メモリが足りなければ、使っていないモデルを降ろし、使い中なら空くのを待ちます。', 'When on, the model named in "model" is loaded. If memory is short, idle models are unloaded; models in use are waited for.')),
      ]),
      section(L('アプリごとの鍵', 'API keys'), [
        line(L('鍵のないアプリは使えないようにする', 'Require an API key'), toggle(api.requireKey, (v) => setConfig((c) => (c.api.requireKey = v)), !S.keys.length && !api.requireKey)),
        note(L('鍵は「Authorization: Bearer <鍵>」で送ります。オフでも、鍵を送ったアプリにはその優先度が使われます。CLI は自分の鍵を使うので、オンでも使えます。', 'Apps send the key as "Authorization: Bearer <key>". Even when off, an app that sends a key gets that key\'s priority. The CLI uses its own key, so it works either way.')),
        S.keys.length ? null : note(L('鍵はまだありません。', 'No keys yet.')),
        ...S.keys.map((k) => keyRow(k)),
        h('div.line', keyName, prSel, manageBox, h('button.btn', { onclick: () => {
          if (keyName.value.trim()) invoke('add_key', { name: keyName.value, priority: pr, canManage: manage });
        } }, L('鍵を作る', 'Create key'))),
        note(L('優先度の高い頼みが先に動きます。同じ優先度なら、アプリごとにかわりばんこです。鍵のないアプリは「ふつう」、この画面の会話は「高い」です。新しい鍵は、すでに読み込んだモデルだけ使えます（「…」で変えられます）。', 'Higher-priority requests run first; apps with the same priority take turns. Apps without a key are Normal; chats in this app are High. New keys can use only models that are already loaded (change this with “…”).')),
        note(L('どのアプリも、同時に頼めるのは 4 件まで（全体で 16 件）です。保護で止まっているときや、空いているメモリが足りないとき、ほかのアプリがモデルを使っているときは、断らずに順番が来るまで待ちます（最大 30 分）。', 'Each app can have up to 4 requests at once (16 in total). While protection is pausing the AI, memory is short, or another app is using a model, requests wait their turn instead of being refused (up to 30 minutes).')),
      ]),
    ];
  },

  cli(st, redraw) {
    if (st.installed === undefined) {
      st.installed = null;
      invoke('cli_installed').then((p) => {
        st.installed = p || false;
        redraw();
      });
    }
    const examples = [
      ['lisorizon', L('端末で会話する', 'Chat in the terminal')],
      ['lisorizon "質問"', L('1 回だけ聞く', 'Ask once')],
      ['lisorizon agent', L('いまのフォルダで作業する', 'Work in the current folder')],
      ['lisorizon exec --work "…"', L('作業を 1 回だけ頼む', 'Run one task')],
      ['lisorizon models', L('モデルの一覧', 'List models')],
      ['lisorizon status', L('保護とモデルの様子', 'Protection and model status')],
      ['lisorizon config set chat.temperature 0.5', L('設定を変える', 'Change a setting')],
      ['lisorizon help', L('すべての使い方', 'All commands')],
    ];
    const act = (install) => invoke('cli_install', { install }).then((m) => {
      st.message = m;
      st.installed = undefined;
      redraw();
    });
    const c = S.config.cli;
    return [
      section(L('コマンドを入れる', 'Install the command'), [
        st.installed ? line(L('入っている場所', 'Installed at'), h('span.val.mono', st.installed)) : note(st.installed === null ? '…' : L('まだ入っていません。', 'Not installed yet.')),
        h('div.line', h('button.btn', { onclick: () => act(true) }, st.installed ? L('入れ直す', 'Reinstall') : L('lisorizon コマンドを入れる', 'Install the lisorizon command')),
          st.installed ? h('button.btn', { onclick: () => act(false) }, L('外す', 'Uninstall')) : null),
        st.message ? note(st.message) : null,
        note(L('アプリと同じフォルダの bin を、あなたの PATH に足します（管理者の許しは要りません）。初めから入れる設定で、外すと、次に開いても入れ直しません。入れたあとに開いた端末で使えます。', 'Adds the bin folder next to the app to your PATH (no administrator rights needed). It is installed by default; if you uninstall it, it stays uninstalled. Works in terminals opened afterwards.')),
      ]),
      section(L('使い方', 'Usage'), [h('div.line', h('div.examples', examples.map(([cmd, what]) => [h('span.mono.selectable', cmd), h('span.secondary', what)])))]),
      section(L('CLI の設定', 'CLI settings'), [
        line(L('アプリが動いていなければ、窓を出さずに起こす', "Start the app without a window if it isn't running"), toggle(c.launchApp, (v) => setConfig((x) => (x.cli.launchApp = v)))),
        line(L('考えた過程を端末に出す', 'Show thinking in the terminal'), toggle(c.showThinking, (v) => setConfig((x) => (x.cli.showThinking = v)))),
        note(L('CLI はアプリの API を通して AI を使うので、保護・メモリの上限・順番待ちがそのまま効きます。', 'The CLI uses the AI through the app\'s API, so protection, memory limits and queueing all still apply.')),
      ]),
    ];
  },
};

/** 鍵の 1 行（優先度・管理・決まり・消す） */
function keyRow(k) {
  const upd = (patch) => invoke('update_key', Object.assign({ id: k.id, priority: k.priority, canManage: k.canManage, autoLoad: k.autoLoad, models: k.models, maxTokens: k.maxTokens }, patch));
  const rules = h('button.link-btn', { title: L('このアプリの決まり', 'Rules for this app') }, icon('ellipsis'));
  rules.onclick = () => {
    const names = S.models.map((m) => m.name);
    const items = [
      { header: L('モデルの自動の読み込み', 'Auto-load models') },
      { label: L('しない（読み込み済みのモデルだけ）', 'Off (loaded models only)'), on: k.autoLoad === false, run: () => upd({ autoLoad: false }) },
      { label: L('する', 'On'), on: k.autoLoad === true, run: () => upd({ autoLoad: true }) },
      { label: L('API の設定に従う', 'Follow the API setting'), on: k.autoLoad == null, run: () => upd({ autoLoad: null }) },
      '-',
      { header: L('使えるモデル', 'Models it can use') },
      { label: L('すべて', 'All'), on: k.models == null, run: () => upd({ models: k.models == null ? S.loaded.map((m) => m.name) : null }) },
      ...names.map((n) => ({ label: n, on: k.models == null || k.models.includes(n), run: () => {
        let list = k.models == null ? [...names] : [...k.models];
        list = list.includes(n) ? list.filter((x) => x !== n) : [...list, n];
        upd({ models: list.length === names.length && names.every((x) => list.includes(x)) ? null : list });
      } })),
      '-',
      { header: L('返事の長さの上限', 'Reply length limit') },
      { label: L('なし', 'None'), on: k.maxTokens == null, run: () => upd({ maxTokens: null }) },
      ...[512, 1024, 2048, 4096, 8192].map((n) => ({ label: L(`${n} 字句`, `${n} tokens`), on: k.maxTokens === n, run: () => upd({ maxTokens: n }) })),
    ];
    menu(rules, items);
  };
  const manage = h('label', { style: { display: 'flex', gap: '5px', alignItems: 'center' }, title: L('モデルの読み込み・降ろす・ダウンロードを頼める', 'Can load, unload and download models') },
    h('input', { type: 'checkbox', checked: k.canManage, onchange: (e) => upd({ canManage: e.target.checked }) }), L('管理', 'Manage'));
  return h('div.line',
    h('div.lbl', h('div', { style: { overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' } }, k.name), h('div.mono.caption', 'lsk-…' + k.hint)),
    select(k.priority, Object.keys(PRIORITY).map((p) => [p, PRIORITY[p]()]), (v) => upd({ priority: v })),
    manage, rules,
    h('button.link-btn', { title: L('鍵を消す', 'Delete key'), onclick: () => invoke('remove_key', { id: k.id }) }, icon('trash')));
}

// MARK: ライセンス

function openLicenses() {
  const pages = [['app', L('このアプリ（MIT）', 'This app (MIT)')], ['brand', L('ロゴ', 'Logo')], ['parts', L('使っている部品', 'Components')]];
  const text = h('pre.box.mono.selectable', { style: { flex: 1, maxHeight: 'none', margin: 0, fontSize: '11px', whiteSpace: 'pre-wrap' } });
  const seg = h('div', { style: { display: 'flex', gap: '4px', background: 'var(--quaternary)', padding: '3px', borderRadius: '8px' } });
  const show = (id) => {
    seg.replaceChildren(...pages.map(([p, title]) => h('button.btn', { style: { flex: 1, border: 0, background: p === id ? 'var(--surface)' : 'transparent' }, onclick: () => show(p) }, title)));
    invoke('license', { page: id }).then((t) => {
      text.textContent = t;
      text.scrollTop = 0;
    });
  };
  const box = h('div.sheet', { style: { width: '700px', height: '560px', padding: '20px', gap: '12px' } },
    h('div', { style: { fontSize: '18px', fontWeight: 600 } }, L('ライセンス', 'Licenses')),
    h('div.secondary', L('コードは MIT License です。lisorizon のロゴは対象外です。AI モデルの条件は、モデルごとに違います。', 'The code is under the MIT License. The lisorizon logo is not. Each AI model has its own terms.')),
    seg, text,
    h('div', { style: { display: 'flex', justifyContent: 'flex-end' } }, h('button.btn.primary', { onclick: () => close() }, L('閉じる', 'Close'))));
  const close = sheet(box);
  show('app');
}

/** 新しいスキルを作る */
function newSkill() {
  const name = h('input', { type: 'text', placeholder: L('名前（例：meeting-notes）', 'Name (e.g. meeting-notes)'), spellcheck: false });
  const desc = h('input', { type: 'text', placeholder: L('いつ使うか（例：会議のメモから議事録を作るとき）', 'When to use it (e.g. making minutes from meeting notes)') });
  const body = h('textarea.field', { placeholder: L('手順（例：1. 日時・出席者を書く 2. 決まったことを箇条書きにする…）', 'Steps (e.g. 1. Write the date and attendees 2. List the decisions…)'), style: { minHeight: '140px' } });
  const err = h('div.caption.c-pink');
  const box = h('div', { style: { display: 'flex', flexDirection: 'column', gap: '8px', width: '380px', textAlign: 'left' } }, name, desc, body, err);
  alertBox(L('新しいスキル', 'New skill'), null, [
    { label: L('作る', 'Create'), primary: true, run: async () => {
      try {
        await invoke('create_skill', { name: name.value, description: desc.value, body: body.value });
      } catch (e) {
        showError(String(e));
      }
    } },
    { label: L('やめる', 'Cancel'), cancel: true },
  ], box);
}

/** 「KEY=値」の行を表にする（sep は = か :） */
function parsePairs(text, sep) {
  const out = {};
  for (const raw of text.split('\n')) {
    const l = raw.trim();
    if (!l || l.startsWith('#')) continue;
    const i = l.indexOf(sep);
    if (i <= 0) continue;
    out[l.slice(0, i).trim()] = l.slice(i + 1).trim();
  }
  return out;
}
function pairsText(obj, sep) {
  return Object.entries(obj || {}).map(([k, v]) => k + sep + (sep === ':' ? ' ' : '') + v).join('\n');
}
/** 引数を分ける（"..." で囲めば空白を含められる） */
function splitArgs(text) {
  const out = [];
  const re = /"([^"]*)"|(\S+)/g;
  let m;
  while ((m = re.exec(text))) out.push(m[1] !== undefined ? m[1] : m[2]);
  return out;
}
function joinArgs(args) {
  return (args || []).map((a) => (/\s/.test(a) ? `"${a}"` : a)).join(' ');
}

/** MCP を足す・直す（i が -1 なら足す） */
function mcpDialog(i) {
  const old = i >= 0 ? S.config.agent.mcp[i] : { name: '', command: '', args: [], env: {}, headers: {}, enabled: true };
  let kind = old.url ? 'http' : 'command';
  const name = h('input', { type: 'text', value: old.name, placeholder: L('名前（例：github）', 'Name (e.g. github)'), spellcheck: false });
  const command = h('input', { type: 'text', value: old.command, placeholder: L('コマンド（例：npx）', 'Command (e.g. npx)'), spellcheck: false });
  const args = h('input', { type: 'text', value: joinArgs(old.args), placeholder: L('引数（例：-y @modelcontextprotocol/server-github）', 'Arguments (e.g. -y @modelcontextprotocol/server-github)'), spellcheck: false });
  const env = h('textarea.field.mono', { value: pairsText(old.env, '='), placeholder: 'GITHUB_TOKEN=ghp_…', spellcheck: false, style: { minHeight: '64px' } });
  const url = h('input', { type: 'text', value: old.url || '', placeholder: 'https://example.com/mcp', spellcheck: false });
  const headers = h('textarea.field.mono', { value: pairsText(old.headers, ':'), placeholder: 'Authorization: Bearer …', spellcheck: false, style: { minHeight: '64px' } });
  const err = h('div.caption.c-pink');
  const cmdPart = h('div', { style: { display: 'flex', flexDirection: 'column', gap: '6px' } }, command, args,
    h('div.caption', L('環境変数（1 行に 1 つ、KEY=値）', 'Environment variables (one per line, KEY=value)')), env);
  const httpPart = h('div', { style: { display: 'flex', flexDirection: 'column', gap: '6px' } }, url,
    h('div.caption', L('見出し（1 行に 1 つ、名前: 値。API キーなど）', 'Headers (one per line, Name: value, e.g. an API key)')), headers);
  const show = () => {
    cmdPart.style.display = kind === 'command' ? 'flex' : 'none';
    httpPart.style.display = kind === 'http' ? 'flex' : 'none';
  };
  const kindSel = select(kind, [['command', L('PC のプログラム（標準入出力）', 'A program on this PC (stdio)')], ['http', L('住所（HTTP）', 'An address (HTTP)')]], (v) => {
    kind = v;
    show();
  });
  show();
  const box = h('div', { style: { display: 'flex', flexDirection: 'column', gap: '8px', width: '420px', textAlign: 'left' } }, name, kindSel, cmdPart, httpPart,
    h('div.caption', L('キーなどの値は、この PC の設定ファイル（config.json）に保存します。', 'Values such as keys are saved in the settings file (config.json) on this PC.')), err);
  const save = () => {
    const n = name.value.trim();
    if (!n) return showError(L('名前を入れてください。', 'Enter a name.'));
    if (S.config.agent.mcp.some((s, j) => s.name === n && j !== i)) return showError(L('同じ名前があります。', 'That name is already used.'));
    const entry = { name: n, command: '', args: [], env: {}, enabled: old.enabled !== false };
    if (kind === 'http') {
      const u = url.value.trim();
      if (!/^https?:\/\//.test(u)) return showError(L('住所は https:// で始めてください。', 'The address must start with https://.'));
      entry.url = u;
      entry.headers = parsePairs(headers.value, ':');
    } else {
      if (!command.value.trim()) return showError(L('コマンドを入れてください。', 'Enter a command.'));
      entry.command = command.value.trim();
      entry.args = splitArgs(args.value);
      entry.env = parsePairs(env.value, '=');
    }
    setConfig((c) => (i >= 0 ? (c.agent.mcp[i] = entry) : c.agent.mcp.push(entry)));
  };
  alertBox(i >= 0 ? L('MCP を直す', 'Edit MCP server') : L('MCP を足す', 'Add MCP server'), null, [
    { label: i >= 0 ? L('保存', 'Save') : L('足す', 'Add'), primary: true, run: save },
    { label: L('やめる', 'Cancel'), cancel: true },
  ], box);
}

const HOOK_EVENT = {
  beforeTool: () => L('道具を使う前', 'Before a tool'),
  afterTool: () => L('道具を使った後', 'After a tool'),
  stop: () => L('返事が終わったとき', 'When a reply ends'),
};

/** フックを足す・直す（i が -1 なら足す） */
function hookDialog(i) {
  const old = i >= 0 ? S.config.agent.hooks[i] : { event: 'beforeTool', tools: '', command: '', enabled: true };
  let event = old.event;
  const tools = h('input', { type: 'text', value: old.tools, placeholder: L('対象の道具（空ならすべて。例：write_file, run_command, github_*）', 'Tools (empty = all; e.g. write_file, run_command, github_*)'), spellcheck: false });
  const command = h('textarea.field.mono', { value: old.command, spellcheck: false, style: { minHeight: '90px' },
    placeholder: "$j = [Console]::In.ReadToEnd() | ConvertFrom-Json\nif ($j.arguments.command -match 'Remove-Item') { [Console]::Error.Write('削除は使わないで'); exit 2 }" });
  const toolsRow = h('div', { style: { display: 'flex', flexDirection: 'column', gap: '6px' } }, tools);
  const show = () => (toolsRow.style.display = event === 'stop' ? 'none' : 'flex');
  const ev = select(event, Object.keys(HOOK_EVENT).map((k) => [k, HOOK_EVENT[k]()]), (v) => { event = v; show(); });
  show();
  const names = (S.tools || []).map((t) => t.name).join(', ');
  const box = h('div', { style: { display: 'flex', flexDirection: 'column', gap: '8px', width: '460px', textAlign: 'left' } }, ev, toolsRow,
    h('div.caption', L('PowerShell のコマンド', 'PowerShell command')), command,
    h('div.caption', L('道具の名前：', 'Tool names: ') + names));
  alertBox(i >= 0 ? L('フックを直す', 'Edit hook') : L('フックを足す', 'Add hook'), null, [
    { label: i >= 0 ? L('保存', 'Save') : L('足す', 'Add'), primary: true, run: () => {
      if (!command.value.trim()) return;
      const entry = { event, tools: tools.value.trim(), command: command.value, enabled: old.enabled !== false };
      setConfig((c) => (i >= 0 ? (c.agent.hooks[i] = entry) : c.agent.hooks.push(entry)));
    } },
    { label: L('やめる', 'Cancel'), cancel: true },
  ], box);
}

const DAYS = () => (LANG === 'ja' ? ['月', '火', '水', '木', '金', '土', '日'] : ['Mo', 'Tu', 'We', 'Th', 'Fr', 'Sa', 'Su']);

/** 定期実行を足す・直す（i が -1 なら足す） */
function scheduleDialog(i) {
  const old = i >= 0 ? structuredClone(S.config.schedules[i]) : { id: crypto.randomUUID(), name: '', prompt: '', time: '08:00', days: [], mode: 'chat', workspace: null, project: null, enabled: true };
  const name = h('input', { type: 'text', value: old.name, placeholder: L('名前（例：朝のニュース）', 'Name (e.g. Morning news)') });
  const prompt = h('textarea.field', { value: old.prompt, placeholder: L('AI への頼み（例：今日の天気とニュースを Web で調べて 3 行でまとめて）', 'Request (e.g. Look up today’s weather and news and sum them up in 3 lines)'), style: { minHeight: '90px' } });
  const time = h('input', { type: 'time', value: old.time });
  const days = new Set(old.days || []);
  const dayRow = h('div', { style: { display: 'flex', gap: '4px', flexWrap: 'wrap' } }, DAYS().map((d, n) => {
    const b = h('button.btn' + (days.has(n) ? '.primary' : ''), { style: { minWidth: '34px', padding: '3px 6px' }, onclick: () => {
      days.has(n) ? days.delete(n) : days.add(n);
      b.classList.toggle('primary', days.has(n));
    } }, d);
    return b;
  }));
  let mode = old.mode || 'chat';
  let folder = old.workspace || null;
  const folderLabel = h('span.caption', folder ? tilde(folder) : L('（未選択）', '(none)'));
  const folderRow = h('div', { style: { display: 'flex', gap: '8px', alignItems: 'center' } }, h('button.btn', { onclick: async () => {
    const f = await chooseFolder(L('作業フォルダを選んでください', 'Choose a work folder'));
    if (f) { folder = f; folderLabel.textContent = tilde(f); }
  } }, L('作業フォルダ…', 'Work folder…')), folderLabel);
  const showFolder = () => (folderRow.style.display = mode === 'work' ? 'flex' : 'none');
  const modeSel = select(mode, [['chat', L('ふだんの会話', 'Chat')], ['work', L('作業モード', 'Work mode')]], (v) => { mode = v; showFolder(); });
  showFolder();
  let project = old.project || '';
  const projSel = select(project, [['', L('プロジェクトなし', 'No project')], ...(S.config.projects || []).map((p) => [p.id, p.name])], (v) => (project = v));
  const box = h('div', { style: { display: 'flex', flexDirection: 'column', gap: '8px', width: '440px', textAlign: 'left' } },
    name, prompt,
    h('div', { style: { display: 'flex', gap: '8px', alignItems: 'center' } }, h('span.caption', L('時刻', 'Time')), time),
    h('div.caption', L('曜日（選ばなければ毎日）', 'Days (none selected = every day)')), dayRow,
    h('div', { style: { display: 'flex', gap: '8px', alignItems: 'center', flexWrap: 'wrap' } }, modeSel, projSel), folderRow);
  alertBox(i >= 0 ? L('定期実行を直す', 'Edit schedule') : L('定期実行を足す', 'Add schedule'), null, [
    { label: i >= 0 ? L('保存', 'Save') : L('足す', 'Add'), primary: true, run: () => {
      if (!name.value.trim() || !prompt.value.trim() || !/^\d{2}:\d{2}$/.test(time.value)) return showError(L('名前・頼み・時刻を入れてください。', 'Enter a name, a request and a time.'));
      if (mode === 'work' && !folder) return showError(L('作業フォルダを選んでください。', 'Choose a work folder.'));
      const entry = { ...old, name: name.value.trim(), prompt: prompt.value, time: time.value, days: [...days].sort(), mode, workspace: mode === 'work' ? folder : null, project: project || null };
      setConfig((c) => {
        c.schedules = c.schedules || [];
        i >= 0 ? (c.schedules[i] = entry) : c.schedules.push(entry);
      });
    } },
    { label: L('やめる', 'Cancel'), cancel: true },
  ], box);
}
