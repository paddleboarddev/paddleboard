# Unreleased

Staging area for the next release's notes. Add a bullet here as user-facing
work lands on `main`; at release time, build clean release notes from these
bullets (see `RELEASING.md`), then reset this file back to an empty `## Next`
section.

## Next

- Changed: PaddleBoard now needs macOS 12 Monterey or later (was 10.15), following Zed.
- Added: Gemma 4 for Local Models, now the only models the picker offers: Gemma 4 E4B (~5.0 GB), or Gemma 4 E2B (~3.1 GB) on machines with less than 16 GB of memory. Models aren't bundled with PaddleBoard; the one you pick downloads when you turn Local Models on. Unlike Gemma 3, Gemma 4 can use the agent's tools, so the local agent can read and edit files and run commands instead of only chatting.
- Changed: Gemma 3 models are now legacy. If you already run one it keeps working and stays selected, marked "(legacy)"; pick a Gemma 4 model in the AI provider settings to switch.
- Improved: the local model now gets its full context window: 128K tokens (was 8K). Long agent threads on the local model are compacted instead of ending in a "start a new thread" banner. On machines with less than 16 GB of memory the window is capped at 32K, where compaction doesn't run yet.
- Improved: Local Models run on a newer llama.cpp (b12818, was b9874). In our test a 94K-token prompt on Gemma 4 E4B took about half as long.
- Improved: semantic search now uses EmbeddingGemma 2, which scores much higher than the previous model on code search and is Apache-2.0 licensed like the Gemma 4 chat models. It downloads (~0.31 GB) the first time you search, and each project's index rebuilds itself once on that search.
- Improved: PaddleBoard now deletes the files the previous Local Models setup left behind: the old llama.cpp server (only installed when running from source) and the previous semantic-search model (~0.33 GB). A Gemma 3 model you downloaded is deleted once you've switched to Gemma 4 and it has started, since the picker no longer offers Gemma 3 (~2.5 GB for the 4B).
- Fixed: the welcome guide, the tour and the sandbox picker no longer call the libkrun sandbox "bundled" or "zero-install". libkrun and libkrunfw, or Apple's `container` tool, are a one-time install for now.
- Added: Canvas mode (working name), a chat-first layout. Click the chat icon in the status bar (or run `canvas: toggle canvas mode`) and the agent chat fills the window, with the threads list beside it. Files you open, or the agent opens, slide in as a drawer on the right, and closing the last one gives chat the window back. Click the icon again to get your previous layout back exactly. It can't be on with Placid mode at the same time; turning one on turns the other off.
