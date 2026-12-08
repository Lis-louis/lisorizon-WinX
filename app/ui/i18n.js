// 画面の言葉。Windows の表示言語が日本語なら日本語、それ以外は英語（アプリ側が決めて snapshot で渡す）
let LANG = navigator.language && navigator.language.startsWith('ja') ? 'ja' : 'en';
const L = (ja, en) => (LANG === 'ja' ? ja : en);

const REASON = {
  chip_hot: () => L('チップが熱くなっています', 'The chip is hot'),
  system_hot: () => L('PC 全体が熱くなっています', 'Your PC is hot'),
  swap: () => L('スワップが増えています（SSD に負担がかかります）', 'Swap use is high, which wears the SSD'),
  memory: () => L('メモリが足りません', 'Memory is running out'),
  battery: () => L('電池の残りが少なくなっています', 'Battery is low'),
  sensor_lost: () => L('PC の様子を測れていません', "Cannot read your PC's sensors"),
  cooling_down: () => L('落ち着くのを待っています', 'Waiting for things to settle'),
};

const APPROVAL = {
  ask: () => L('毎回たずねる（おすすめ）', 'Always ask (recommended)'),
  'auto-edit': () => L('ファイルの書き換えは自動', 'Auto-edit files'),
  'full-auto': () => L('すべて自動（囲いの中）', 'Full auto (inside the sandbox)'),
};

const LEVEL = {
  gentle: () => L('やさしい', 'Gentle'),
  balanced: () => L('標準', 'Balanced'),
  loosest: () => L('速さ優先', 'Faster'),
};

const PRIORITY = {
  low: () => L('低い', 'Low'),
  normal: () => L('ふつう', 'Normal'),
  high: () => L('高い', 'High'),
};

const RISK = {
  read: () => L('ファイルを読みます。', 'Reads files.'),
  write: () => L('ファイルなどを変えます。', 'Changes files or other data.'),
  execute: () => L('コマンドを動かします。書き込みは作業フォルダの中だけです。', 'Runs a command. It can write only inside the work folder.'),
  network: () => L('PC の外のネットを使います。', 'Uses the internet.'),
  personal: () => L('クリップボードなど、あなたの情報を読みます。', 'Reads your personal data, such as the clipboard.'),
  memory: () => L('これからの会話のために覚えます。設定の「会話」でいつでも消せます。', 'Saves this for future chats. You can delete it any time in Settings → Chat.'),
};

const VISION = {
  auto: () => L('自動', 'Automatic'),
  text: () => L('文だけ', 'Text only'),
  vision: () => L('画像も読む', 'Text and images'),
};
