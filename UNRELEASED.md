# Unreleased

Staging area for the next release's notes. Add a bullet here as user-facing
work lands on `main`; at release time, build clean release notes from these
bullets (see `RELEASING.md`), then reset this file back to an empty `## Next`
section.

## Next

- Changed: PaddleBoard now needs macOS 12 Monterey or later (was 10.15), following Zed.
- Added: Gemma 4 for Local Models. New setups start on Gemma 4 E4B (~5.0 GB), or Gemma 4 E2B (~3.1 GB) on machines with less than 16 GB of memory. Unlike Gemma 3, both can use the agent's tools, so the local agent can read and edit files and run commands instead of only chatting. If you already use a Gemma 3 model it stays selected; pick a Gemma 4 model in the AI provider settings to switch.
- Improved: the built-in local model now gets its full context window: 128K tokens for Gemma 3 4B (was 8K) and 32K for Gemma 3 1B. Long agent threads on the local model are compacted instead of ending in a "start a new thread" banner. On Macs and PCs with less than 16 GB of memory the window is capped at 32K, where compaction doesn't run yet.
- Fixed: the welcome guide, the tour and the sandbox picker no longer call the libkrun sandbox "bundled" or "zero-install". libkrun and libkrunfw, or Apple's `container` tool, are a one-time install for now.
