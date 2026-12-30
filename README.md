<p align="center">
  <img src="assets/app-icon.png" width="128" alt="lisorizon-winX icon">
</p>

<h1 align="center">lisorizon-winX — local AI that puts your PC first</h1>

<p align="center">
  <b>English</b> | <a href="README.ja.md">日本語</a>
</p>

<p align="center">
  An app that runs AI on your own Windows PC.<br>
  When the PC gets hot, the AI slows itself down.
</p>

---

The Windows version of [lisorizon-MLX](https://github.com/Lis-louis/lisorizon-MLX) for Mac. It works and looks the same as the Mac app; the AI runs on [llama.cpp](https://github.com/ggml-org/llama.cpp) (GGUF models).

## Features

- **Protection first**: slows the AI down as the PC heats up, and pauses it when it gets too hot
- **More than heat**: also pauses on heavy page-file writing, severe memory shortage, or low battery
- **Doesn't hold on to memory**: unloads idle models after 10 minutes, and right away when memory runs short and Windows starts paging out
- **Always on**: choose from three protection levels. The minimum protection can't be turned off
- **Chat**: talk with an AI running on your PC. Conversations are saved, searchable, and can be resumed
- **Agent**: the AI uses tools to help with everyday tasks — calculations, organizing files, searching the web. It always asks before changing anything
- **Create images and short videos**: make images from text, change an image you have, or make a short silent clip, entirely on your PC. From its own screen, in a chat, or over the API
- **Work mode**: pick a folder and the AI reads and edits files there and runs commands. Commands run in a sandbox (a Windows AppContainer)
- **Context sized to memory**: the context limit comes from memory and the model, and is larger for work. Near the limit, earlier messages are summarized
- **CLI**: chat, work and manage models from a terminal with `lisorizon`. It goes through the app's API, so protection still applies
- **Settings**: open with Ctrl+, . Recommended values to start, and "Restore recommended" for each section. The app and the CLI share the same settings
- **Models**: download GGUF models from Hugging Face, or use files you already have
- **GPU**: uses Intel, NVIDIA and AMD GPUs through Vulkan, and falls back to the CPU
- **Usable from other apps**: an OpenAI-compatible API, reachable only from this PC
- **Many apps, many models**: loads the model an app asks for and swaps models within the memory limit. Simultaneous requests are queued
- **Tool calls and images**: OpenAI-style `tools`, and images (`image_url` data: URLs)
- **Per-app keys and priority**: decide whose requests go first, and optionally refuse apps without a key
- **Built with** Rust, [Tauri](https://tauri.app) and llama.cpp. Japanese and English, light and dark

Work in progress.

## Requirements

- Windows 10 (22H2) or Windows 11, 64-bit (x64)
- 16 GB of memory or more (32 GB or more recommended)
  - It has only been tested on a PC with 32 GB of memory (Intel Core Ultra 7 155H, Intel Arc integrated GPU)
  - It has not been confirmed to work with 16 GB (it has been reported not to work). If you try, use the lightest model (Gemma 4 E2B) and close other apps
- For the GPU, a Vulkan-capable driver (recent Intel, NVIDIA and AMD drivers include it)

## Install

| Your computer | Download | Size |
|---|---|---|
| Windows 10 (22H2) or 11, 64-bit | [**lisorizon-winX_0.1.17_x64-setup.exe**](https://github.com/Lis-louis/lisorizon-WinX/releases/download/v0.1.17/lisorizon-winX_0.1.17_x64-setup.exe) | about 16 MB |

[What's new](https://github.com/Lis-louis/lisorizon-WinX/releases/latest) · [Earlier versions](https://github.com/Lis-louis/lisorizon-WinX/releases)

1. Download the `setup.exe` from the table above
2. Run it and follow the steps (no administrator rights needed; it installs for your account only)
3. Open lisorizon-winX from the Start menu

> The app isn't code-signed, so the first launch may show "Windows protected your PC".
> If you trust where you got it, click **More info → Run anyway**.
> PCs managed by a company or school may not allow it. You can also build it yourself.

To check that your download is intact, compare the result of `Get-FileHash <file>` (Windows PowerShell) with `SHA256SUMS.txt` on the [release page](https://github.com/Lis-louis/lisorizon-WinX/releases/latest).

**Updates (automatic)**: once a day the app asks GitHub for the latest version (it sends only the app's name and version).
When a new version is out, the app downloads its installer and checks it against the SHA-256 GitHub reports.
When it's ready you'll get a Windows notification, and **it's installed silently when you quit the app**.
"Restart to Update to …" at the bottom of the sidebar installs it now and reopens the app. If you shut down the PC without quitting, it's installed by the automatic start the next time you sign in. Settings, conversations and models stay.
To stop automatic installs, turn off "Install new versions automatically" in Settings → General (you'll then only be notified, with a link to the download page).

Uninstall: remove lisorizon-winX in **Settings → Apps → Installed apps**. Downloaded models, settings and conversations stay
(`%LOCALAPPDATA%\lisorizon-winX`). Delete that folder too if you don't need them.

## Usage

1. Click "Models" at the bottom left. At the top are three **recommended models** chosen from your PC's memory and GPU (light and fast / balanced / most capable): click "Download".
   For another model, type a GGUF repository such as `ggml-org/gemma-4-E2B-it-GGUF` and click "Download".
   Add a quantization like `author/name:Q8_0` to choose one (Q4_K_M by default).
   If you already have GGUF files, put each model in its own folder inside the models folder ("Open" shows it). "Choose…" changes the folder
2. Click "Use" next to the model
3. Type a message and press Enter (Shift+Enter for a new line)

Models larger than "Memory for models" (70% of the PC's memory by default) can't be chosen.
Within that limit, several models can be loaded at once. Pick the model for a conversation in the toolbar.
"Unload" frees the memory a model was using.

The "…" next to a model chooses whether to load it with image support ("Automatic" by default: images are read when an image part (`mmproj-….gguf`) sits next to the model).

### Conversations

- Conversations are saved automatically and listed on the left. Right-click to rename or delete. Search from the field at the top
- Attach text, PDFs and images with the paperclip button or by dropping files on the conversation
- The meter at the top right shows the conversation length (tokens) and the limit

### Agent (tools)

With a model that supports tool calling (Gemma 4, Qwen3 and others), the AI can use tools.

| Tool | What it does | Before using |
|---|---|---|
| Time and math | Today's date, exact calculations | Doesn't ask |
| Files | List, read, search, write, edit, move, make folders | Reading doesn't ask. Changes ask |
| Clipboard | Read and set | Asks |
| Web | Search and read pages (off by default) | Turning it on counts as permission |
| Remember | Remember things about you for later conversations | Always asks |
| Search your documents | Finds matching passages in the folders added in Settings → Library | Doesn't ask |
| Create images | Makes a new image and shows it in the chat (only when an image model is installed) | Doesn't ask |
| Create videos | Makes a short clip and shows it in the chat (only when a video model is installed) | Doesn't ask |
| MCP | External tools you add in Settings | Asks unless marked read-only |

- In normal chats, the AI can read and write only in the folders added in Settings → Agent
- Choose what runs without asking: "Always ask (recommended)", "Auto-approve file edits" or "Full auto". You can change it per conversation
- Each tool use leaves a record in the conversation (with the diff for edits)
- The Mac app's Calendar and Reminders tools aren't available on Windows

### Answering from your documents

Add folders in Settings → Library. When you ask about them in a chat, the AI searches for the matching passages and answers with the file names. It needs a small embedding model (0.6 GB, downloaded there). The index stays on this PC.

- It reads text, PDF, Word (docx), CSV, web pages and code. Scanned PDFs and hidden files are not read
- Changed files are read again automatically when the AI searches

### Training a model on how to answer

Open Training in the sidebar, add examples (a JSONL file, or chats you pick), and a small add-on (LoRA) learns that style. The original model is not changed. When it finishes, the app shows answers from before and after, and the result appears in your models as "base model+name".

- At least 10 examples; 50 or more work best. One tenth is held out to notice over-training, and the best point is kept
- You can stop and continue later. Chats wait while training runs, and the protections apply
- Llama, Qwen3, Qwen3.5, Gemma 3 and Gemma 4 models can be trained
- Examples and results stay on this PC. For facts and documents, use Settings → Library instead

### Creating images and videos

Click **Create** at the top of the sidebar. The first time, download the model there. An interrupted download continues where it left off.

- **Images**: [FLUX.2 klein 4B](https://huggingface.co/black-forest-labs/FLUX.2-klein-4B) (7 GB, Apache-2.0). Describe the image, choose a shape and how many, and click **Create** (Ctrl+Enter). Add a **Source Image** to have it changed as you describe. A style trained on the Mac version can be used here too: choose **Import Style** and pick its folder (training an image style on Windows is not available)
- **Videos**: [FastWan2.2 5B](https://huggingface.co/FastVideo/FastWan2.2-TI2V-5B-FullAttn-Diffusers) (7.9 GB). It makes silent clips of 1 to 5 seconds at 832×480 or 1280×704, from text or starting from an image. English descriptions work best
- Right-click a result to reuse its settings, use it as a source, animate it, or move it to the Recycle Bin
- Results are saved in `%LOCALAPPDATA%\lisorizon-winX\media`, with a metadata mark that they were made by AI. Nothing is sent outside your PC
- Chat models are unloaded when memory is needed, and chats wait until it finishes. The same protection applies between steps, and it stops if it needs much more memory than expected
- **Making images and videos, and finishing a training run in the app, have not been tested on Windows yet.** Speed and memory use have not been measured either

### Work mode

Choose "New Work Session…" from the ▾ next to the New Chat button (or Ctrl+Shift+N) and pick a folder to ask for work in it.

- The AI reads files in the folder, edits them, and runs commands (PowerShell) to check its work
- Commands run in a sandbox (a Windows AppContainer). They can write only to the work folder and the sandbox's own temp folder, and can't read your other files. No network by default
- If the folder has an `AGENTS.md`, the AI follows it
- "Review changes" in the "…" menu at the top right reviews uncommitted changes (the git diff)

### Context limit

- **Automatic (recommended)**: set from the model's shape and the free memory. Normal chats go up to 32k tokens; work mode and requests from other apps get as much as memory allows
- **Custom**: choose a number in Settings → Chat. It never goes past the memory-based limit
- Near the limit, earlier messages are summarized (or summarize now from the "…" menu)
- Protection still applies in long conversations: more heat or page-file writing slows and stops the AI

### Settings

Open with Ctrl+, . Sections: General, Protection, Models, Chat, Agent, Web, API and CLI, all starting at recommended values.
Settings are saved in `%LOCALAPPDATA%\lisorizon-winX\config.json` and shared by the app and the CLI.

- **Chat**: context limit, reply length, temperature, custom instructions, memory (view and delete items), saving conversations
- **Agent**: whether to use tools, approvals, per-tool switches, allowed folders, network and time limits for commands, MCP
- **Web**: whether to search the web (off by default). DuckDuckGo, Brave Search API or SearXNG

### Shortcuts

| Keys | Action |
|---|---|
| Ctrl+N | New chat |
| Ctrl+Shift+N | New work session |
| Ctrl+, | Settings |
| Ctrl+. | Stop the reply |
| Ctrl+Q | Quit |

## CLI

The `lisorizon` command for terminals (PowerShell, Command Prompt, Windows Terminal) is set up by default: the installer adds the app's `bin` folder to your PATH (open a new terminal to use it). If that fails, the reason is shown in the app and in `%LOCALAPPDATA%\lisorizon-winX\logs\cli.log`.
You can install or uninstall it in Settings → CLI; once uninstalled, it stays uninstalled.
The AI runs through the app's API, so protection, memory limits and queueing all apply. If the app isn't running, it's started without a window.

```powershell
lisorizon                              # chat in the terminal
lisorizon "Sort out today's plan"      # ask once
lisorizon agent                        # work in the current folder
lisorizon exec --work "Fix the tests"  # one work request
git diff | lisorizon "Explain this change"
lisorizon resume                       # saved conversations (lisorizon resume <id> to resume)
lisorizon models                       # models (also pull, load, unload)
lisorizon status                       # protection and model status
lisorizon config set chat.temperature 0.5
lisorizon help                         # everything
```

- In a conversation, use `/help`, `/model`, `/approval`, `/review`, `/compact`, `/attach` and more. Ctrl+C stops a reply. `/quit` or Ctrl+Z then Enter quits
- `--approval ask|auto-edit|full-auto` sets what runs without asking, `-m` the model, `-p` a settings profile (`profiles` in the config)
- Without a terminal (in a pipe, for example), actions that need approval are denied

## Protection

| Level | Starts slowing | Slowest | Pauses | Page-file writes that pause | Battery that pauses |
|---|---|---|---|---|---|
| Gentle | 88℃ | 100℃ | 103℃ | 2 GB | under 30% |
| **Standard** (default) | 95℃ | 105℃ | 110℃ | 4 GB | under 20% |
| Speed first | 106℃ | 114℃ | 116℃ | 4 GB | under 10% |

- Windows PCs often run hot with their fans on, so the pause temperatures are set high. CPUs have their own limit (usually 95–110℃) and slow themselves down near it; on CPUs with a lower limit, the temperatures in the table may never be reached
- Checks the PC about once a second
- After a heat pause, resumes gradually once the temperature is 7℃ below the pause temperature and a short wait has passed (30 seconds for speed first, 60 seconds otherwise)
- Unloads idle models after the set time (10 minutes by default); the next message loads them again
- Unloads right away when Windows starts paging out while memory is short, or when page-file use grows by 1 GB after loading
- A model that uses 40% or more of the PC's memory runs alone: other models are unloaded first, never loaded side by side (minimum protection; can't be changed)
- If page-file or memory trouble lasts 30 seconds, all models are unloaded
- Doesn't load a model when other apps leave too little free memory (less than the model plus 2 GB), even within the percentage limit

### Freeing memory

When a model needs more memory than is free, lisorizon closes unused programs first and then loads it (Settings › Memory).

- **Allowed to close**: items on this list are closed automatically and on API requests (asked to close their windows, then force-quit if they do not stop). They are matched by executable path or a pid file
- **Unused apps**: only if you turn it on, apps you have not used for a while are asked to close their windows, longest unused first (they ask about unsaved documents). Apps working in the background, such as playing sound or computing, are left alone
- **Other apps**: only when you press Close in the list in Settings
- **Never closed**: Windows components (the Windows folder and Store apps), the app in front, other users' or service processes, lisorizon itself, and the never-close list (terminal and editor apps are on it from the start)

You get a notification when something is closed. No administrator rights are used.

## API

Turn on "Allow other apps" to use it at this address. It stays on the next time you open the app.

```
http://127.0.0.1:8081/v1
```

| Path | What it does |
|---|---|
| `GET /v1/models` | Available models (`loaded` tells whether one is loaded) |
| `POST /v1/chat/completions` | Chat (`stream`, `tools` and images supported) |
| `POST /v1/embeddings` | Embeddings with an embedding model (OpenAI format: `input`, `dimensions`, `encoding_format`) |
| `POST /v1/images/generations` | Makes images with an image model (OpenAI format; returns base64 PNG) |
| `POST /v1/videos` | Starts making a video and returns at once (OpenAI format) |
| `GET /v1/videos`, `GET /v1/videos/{id}` | Your app's videos, and the status of one |
| `GET /v1/videos/{id}/content` | The finished video (MP4) |
| `DELETE /v1/videos/{id}` | Stops or deletes a video |
| `GET /api/v1/status` | Protection, per-model state, queue |
| `POST /api/v1/models/load` | Load a model (`{"model": "name"}`) |
| `POST /api/v1/models/unload` | Unload a model (all of them without `model`) |
| `POST /api/v1/models/pull` | Download from Hugging Face (`{"model": "author/name[:QUANT]"}`; progress in status `download`) |
| `GET /api/v1/memory` | Free memory, and the running items on the "allowed to close" list |
| `POST /api/v1/memory/reclaim` | Closes items on the "allowed to close" list to free memory (`{"need_gb": 2}` closes only what is needed; leave it out to close them all). Never closes other apps |
| `POST /api/v1/web/search` | Searches the web with the provider set in Settings (`{"query": "..."}` → `results` with `title`, `url`, `snippet`). Returns 403 `web_disabled` when web access is off |
| `POST /api/v1/web/fetch` | Reads a public web page as text (`{"url": "https://..."}` → `text`). Addresses inside this PC or your home network are refused |

```powershell
curl.exe http://127.0.0.1:8081/v1/chat/completions `
  -H "Content-Type: application/json" `
  -d '{\"model\":\"gemma-4-E2B-it-GGUF\",\"messages\":[{\"role\":\"user\",\"content\":\"Hello\"}],\"max_tokens\":100}'
```

- **Choosing a model**: put a name from the model list in `model`. It's loaded if needed.
  When memory is short, models idle for a while are unloaded; if only busy models remain, the request waits.
  Without `model`, the last-used model answers. Turning off "Load models named in requests" limits requests to loaded models
- **Simultaneous requests**: replies are generated one at a time (so they don't fight over the GPU). Waiting requests run by priority, then in arrival order
- **Tool calls**: `tools` and `tool_choice` (`auto` or `none`). `tool_calls` in replies and `role: "tool"` results use the OpenAI format
- **Images**: put a data: URL (base64 PNG, JPEG, WebP or GIF, up to 20 MB each) in `image_url`. Files on this PC and images on the web aren't read. Only models loaded with image support can use them
- **Creating images**: `prompt`, `size` (`"1024x1024"`; each side 256 to 1536 in steps of 16, up to 1,048,576 pixels in total), `n` (1 to 4), and `model` if you want to name it.
  Two additions to the OpenAI format: `seed` (the same seed makes the same image) and `image` (a data URL to change). To use an image style, add `style` (its name) and `style_strength` (0 to 2). Only `b64_json` and PNG are supported. The app needs permission to load models. Images made over the API are not kept on this PC
- **Creating videos**: `prompt`, `seconds` (1 to 5), `size` (`832x480`, `480x832`, `1280x704` or `704x1280`), `seed`, `model`, and `input_reference` (a `data:` URL of a PNG or JPEG to start from). Poll `GET /v1/videos/{id}` until `status` is `completed` (or `failed`), then get `/content`.
  An app sees only its own videos, can have up to 4 waiting, and finished videos are deleted after 1 hour. To get the models over the API, pull `FLUX.2-klein-4B` or `FastWan2.2-TI2V-5B`
- **Reasoning**: `reasoning_effort` (`low`, `medium`, `high`) and `chat_template_kwargs` (for example `{"enable_thinking": false}`) are passed to the model's template. With `stream`, reasoning comes back in `reasoning_content`
- **Context**: the limit comes from the model and memory (status `context`). Going over returns a 400 with `code` `context_length_exceeded`.
  Add `"lisorizon_task": "chat"` to use the smaller limit for normal chats
- **Port**: change it in Settings → API

### Per-app keys

Create a key for each app in Settings → API. A key is shown once, when it's created (the app stores only its SHA-256).

```powershell
curl.exe http://127.0.0.1:8081/v1/chat/completions -H "Authorization: Bearer lsk-…" …
```

- **Priority**: high, normal or low. Apps without a key are normal
- **Admin**: only keys with this on may load and unload models
- **Refuse apps without a key**: when on, requests without a valid key are refused (off by default). Wrong keys are always refused
- **Per-key rules** (the "…" button): whether it may load models by name (off for new keys: only loaded models), allowed models, and a reply-length limit

### For app developers

Many apps can share lisorizon-winX. Requests join a queue and are answered when their turn comes instead of being refused (up to 30 minutes).

- While protection is pausing the AI, free memory is short, or another request is using a model, requests wait until things settle
- After a model is unloaded because memory ran short, nothing is reloaded for 5 minutes, and for 30 minutes models of that size or larger wait for 2 GB more free memory than usual (so they aren't loaded and dropped over and over)
- A model loaded by another app isn't swapped out until it has been idle for the "unload idle models" time. Models last used with the same key are swapped without waiting (only when loading fails are idle models unloaded for a retry)
- With `stream: true`, a comment line `: lisorizon queue reason=… position=… waited=…` arrives every 10 seconds while waiting (OpenAI clients skip it). Use a long connection timeout (30 minutes or more)
- Once those lines have started, failures arrive as an `error` event in the stream instead of a status code
- `queue` in `GET /api/v1/status` lists waiting requests with the model, reason (`queued`, `model_in_use`, `model_recently_used`, `memory`, `protection`) and seconds waited. For `memory` it also shows what is needed (`need_gb`) and free (`free_gb`)
- `last_unload` in the same reply shows the last unloaded models and why (`idle`, `replaced`, `requested`, `memory_pressure`, `swapping`, `swap_grew`, `protection`); `cooldown_s` is the seconds until models can be loaded again after a protective unload

| Status | `error.code` | Meaning |
|---|---|---|
| 503 | `queue_timeout`, `protection_paused` | Its turn didn't come, or protection stayed on, for 30 minutes |
| 429 | `too_many_requests` | This app already has 4 requests (16 in all) running or waiting |
| 503 | `memory_low`, `model_cooldown`, `model_in_use` | Returned by 0.1.14 and earlier (newer versions wait instead) |

- These replies carry a `Retry-After` header and `error.retry_after` (seconds). Wait at least that long before retrying; don't retry in a tight loop
- Requests with the same priority take turns between apps
- When an app disconnects, its reply stops right away and the GPU is freed
- `GET /api/v1/status` shows protection, loaded models and request counts

> With no key required (the default), other apps and users on the same PC can use the API too.

### Keep it running

- **Keeps running in the notification area when the window is closed**: closing the window doesn't stop the API. Open or quit from the icon in the taskbar's notification area
- **At sign-in, start the API without opening a window**: on by default. Opening an app installed with the installer registers it in your account's startup items (`HKCU\…\Run` in the registry). Turning it off removes it
- **Loading log**: why models were loaded, waited or unloaded, and why protection paused (with the temperature and free memory), is kept in `%LOCALAPPDATA%\lisorizon-winX\logs\models.log` (only on this PC, never conversation content; a new file every 1 MB, keeping one older file)

## Good to know

- The app reduces heat and storage wear; it doesn't guarantee your hardware won't fail
- Temperatures are read from Windows' "Thermal Zone Information". On some PCs they differ from the actual CPU or GPU temperature, or can't be read; when they can't, the AI doesn't run at full speed
- Page-file use is measured for the whole PC. If other apps use a lot, the AI may stay paused
- Replies are limited to 8,192 tokens and request bodies to 32 MB. The input limit comes from the model and memory
- Work-mode commands run in a sandbox but can still read Windows and folders where apps are installed. MCP programs run without a sandbox; use only ones you trust
- With web search on, search terms and the addresses of pages opened are sent outside your PC

## Build

You need [Rust](https://rustup.rs), Visual Studio 2022 Build Tools (Desktop development with C++), [CMake](https://cmake.org), [LLVM](https://llvm.org) (libclang), the [Vulkan SDK](https://vulkan.lunarg.com), and Node.js (for the installer).

```sh
# in Git Bash
git clone https://github.com/Lis-louis/lisorizon-WinX.git
cd lisorizon-WinX
source scripts/env.sh     # finds Visual Studio, CMake and Vulkan
cargo build -p lisorizon-app -p lisorizon   # the first build takes 10+ minutes
cargo test --workspace    # tests (no AI model needed)

bash scripts/package.sh   # makes the installer (C:/lzw/release/bundle/nsis/)
```

Build output goes to `C:/lzw` (to stay under Windows' path-length limit).

## Project layout

```
crates/core/     protection rules, settings, conversations, agent, tools, sandbox, API parsing, tests
crates/engine/   runs AI with llama.cpp, sensors, the OpenAI-compatible API server
crates/procs/    lists running programs, their memory, and closes them (for freeing memory)
app/             the app (Tauri); the UI is in app/ui
train/           LoRA training helper, built on qvac-fabric (a llama.cpp fork)
media/           image and video helper, built on stable-diffusion.cpp
cli/             the CLI (the lisorizon command)
scripts/         build and packaging tools
assets/          icon and the lisorizon logo
```

## Problems and requests

Please use [Issues](https://github.com/Lis-louis/lisorizon-WinX/issues/new/choose). **Anyone can read them, so do not include chat contents, API keys, or personal information.** Report security problems as described in [SECURITY](SECURITY.md).

## License

**The code and the logo have different licenses.** The logo has its own terms.

| What | License |
|---|---|
| Code (`crates/`, `app/`, `cli/`, `scripts/`) and the app icon (`assets/app-icon.png`) | [MIT License](LICENSE) |
| **The lisorizon logo** (`assets/lisorizon_logo.png`) | **Not MIT; its own license**: [Logo guidelines](BRAND_GUIDELINES.md#english) |
| Components the app uses | [Their own licenses](THIRD_PARTY_LICENSES.txt) (MIT, Apache 2.0 and others) |
| AI models | Not included. Terms differ for each model |

Screenshots and videos that show the logo are fine if not monetized.
For the logo, the following are not allowed:

- Extracting, reposting or redistributing it
- Using it in other works or services
- Commercial use
- Using it to train AI

If you distribute a modified app, remove the logo and use a name and icon that can't be mistaken for the official one.
The app works without the logo (the splash screen is skipped).

```
Code © 2026 Lis-louis (MIT License)
lisorizon logo © Lis-louis (all rights reserved except as allowed in the guidelines)
```
