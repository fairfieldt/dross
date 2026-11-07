# webb3 client parity: Windows and Oscar

Audited 2026-11-06. Windows and server at webb3 `878d6f45` (`/tmp/webb3-audit`). Dross client at `d93394d`
plus the uncommitted work on branch `toolkit-iteration`. Read the code, not the file names; nothing was built or run.
`window.rs` has since been split by section into `D:window/`, so older `D:window.rs` line numbers are of the file as audited.

**Citations.** `W:` is a file under `windows/Webb.Windows/` or `windows/Webb.Core/` (`Core/` marks the second where a
name is in both). `D:` is `dross/desktop/webb3/src/`, `web:` is `web/src/`, `srv:` is `crates/server/src/`, `UI:` is
`dross/desktop/ui/src/`. Toolkit citations name the symbol rather than a line, because another task was editing `ui/`
during this audit.

**Status.** Present, Partial (says what's missing), Missing, N/A (doesn't make sense on Oscar, with why).
**Priority.** P0: without it this isn't a daily-use client. P1: expected. P2: nice to have.
**Size.** S: under a day. M: a few days. L: a week or more. Rough, for ordering only.
**Needs.** `T1`, `T2`… are the toolkit items in section 7. `L1`, `L2`… are the platform limits in the same section.

## 1. Summary

Of the 206 features in sections 2 and 3: **14 Present, 41 Partial, 130 Missing, 21 N/A**, with 37 rated P0. Settings (section 4) is on top of that, and is done: its table says what differs.

The PoC is a good read-and-reply client for one task at a time: real Markdown, tags, tool rows, pictures, reconnect and
catch-up. It isn't yet a place to run your work from. These findings matter most:

1. **The Windows transcript is the web client.** `TaskWebViewAdapter` loads `#/embed/s/<id>?composer=native&files=1` in
   WebView2 (W:Webb.Windows/Platform/TaskWebViewAdapter.cs:212). Oscar has no browser engine, so the parity target for the
   transcript is `web:SessionView.tsx`, `ItemView.tsx` and `AgentTools.tsx` (about 4,000 lines), not C#. Live streaming
   text, activity lines, pending sends with Unsend and Send now, thinking, plans, agent cards, call cards, background
   tasks, inline questions and Find all come from there. Built in D:window/transcript_view.rs: section 2.3 says what's left.
2. **Ended tasks can't be messaged on Oscar.** Windows and the web allow a send when `resume || control.can.send`, where
   `resume = !live && harness != null && relation != "subagent"` (web:SessionView.tsx:1453-1456). Dross reads only
   `control.can.send` (D:api.rs:66, D:window.rs:684-687), so every finished task has a disabled message box.
3. **The Oscar task list shows things it shouldn't.** The initial load is filtered by the server, but each live `session`
   event is inserted with no filter except `archived` (D:window.rs:493-499). Subagents, resident agents, hidden-machine
   tasks and empty sessions appear as soon as they change. Grouping uses the server's `lifecycle` alone, which ignores
   the agent-made and older rules and the promotion of a parent when a descendant needs the user.
4. **A draft follows you to the wrong task.** The message box is one `TextArea` that nothing clears on a task switch
   (D:window.rs:648-677), so unsent text is offered to whichever task opens next.
5. **Some inbox items can't be answered or judged.** A secret question with no options has no answer field
   (D:window.rs:963). Approvals show text only, without the before and after disclosure (W:Webb.Windows/InboxViews.cs:274-300).
   Permission buttons are hard-coded to three decisions (D:window.rs:733), while the server's `options` decide what's
   offered and can be empty (web:SessionView.tsx:1397).
6. **What you asked about, specifically.**
   - The **Webb tab** is a section holding the resident agent's own transcript with a message box, a Start state, and an
     unread count from the server, plus **Notes** and **Scouts** nested under it. See section 3.
   - **Settings** has nine pages and two commands. Oscar has eight pages and no commands. See section 4.
   - **Filtering and grouping** is six groups, eight match clauses, and a hierarchy pass that promotes parents. Exact
     rules and test vectors are in section 5.
7. **The toolkit gap is mostly `List`, not new widgets.** The sidebar, task list, inbox, files, notes, scouts and settings
   list are all one flat list in Windows too (`TaskHierarchy` says so in its summary). A richer `List` row, not a `Tree`,
   unlocks most of the client. `Select` needs its options changeable, and there's no way to hide a control. See section 7.
8. **Oscar's platform gaps are smaller than they look, with one surprise:** the launcher grants an app `files` or
   `network`, never both (`oscar/apps.conf`), so webb3 has nowhere to keep drafts, preferences or downloads. (Since fixed: L2.)

**Where the Windows docs and code disagree.** The code wins in this report. Don't port from the docs:

| Docs say | Code does |
|---|---|
| Inbox groups: Needs you, Finished tasks, To-dos, Completed (docs/windows.md:50) | Needs you and History only; To-dos is a button (W:Webb.Windows/InboxViews.cs:18-35, MainWindow.xaml:112) |
| Tasks has machine and agent filters (docs/windows.md:57) | Mode and machine only. `TaskFilter.Harness` exists but no control sets it (W:MainWindow.xaml:124-127, TaskViews.cs:21). The web has it |
| A, D, E keys act on items (SettingsDevice.cs:66, README.md) | Removed. `Root_PreviewKeyDown` says letters never answer; only J and K work (W:MainWindow.xaml.cs:1057-1059). The Keyboard help text is stale |
| Toasts have Allow, Deny and reply buttons (docs/windows.md:203) | Text only; activation just opens the item (W:Webb.Windows/Notifications.cs:94, 133-134) |
| New task is a dialog (docs/windows.md:231) | A page; the dialog is only the To-do start chooser (W:NewTaskViews.cs:39, TaskViews.cs:427) |

Windows copy that fails your UI copy rules shouldn't be ported either: "Your work, in one place" (W:MainWindow.xaml:182),
"Your tasks, messages and next steps…" (W:MainWindow.xaml:259), and the credential and update explanations in This device
and About.

## 2. Feature tables

### 2.1 Window, navigation and layout

| Feature | Windows behavior | Dross status | Needs | Pri | Size |
|---|---|---|---|---|---|
| Sections | Inbox, Webb (Notes, Scouts nested), Tasks, Files, then Settings pinned last (W:MainWindow.xaml:74-92) | **Present**: a sidebar with each section, and Settings at the bottom (D:window/sidebar.rs). A section that isn't built yet has an empty page | List v2 or nav list (T1) | P0 | M |
| Sidebar counts | Numeric badge on Inbox (`InboxRules.BadgeCount`) and Webb (`GET /api/webb/unread`); hidden at 0 (W:InboxCountViews.cs:12-14, WebbUnreadViews.cs:14-16) | **Present** for Inbox, by `BadgeCount`, and for Webb from `Answer::WebbUnread`, hidden at 0 (D:window/sidebar.rs), asked for when the stream connects, whichever section is on show (3.4) | List v2 badge (T1) | P0 | S |
| Fold Notes and Scouts | Only the chevron folds; activating Webb opens it; remembered locally; going to a child unfolds (W:SectionTranscripts.cs:357-368, Rules.cs:29-31) | **Present**: only the chevron folds, remembered in `store`, going to a child unfolds, and what's folded away shows as Webb | List v2 disclosure with its own hit area (T1) | P1 | S |
| Collapsible sidebar and rail | Expanded 307, compact rail 58 with badge under the icon, minimal under 641; toggle in title bar; remembered (W:MainWindow.xaml:41-44, Sidebar.cs:61-71) | **Missing** | Icons, `Event::Resized` (exists) | P2 | M |
| Three panes | Sidebar, list 360 (300-480), detail (W:MainWindow.xaml:102-106). Stacked below 700 with Back; Webb has no list pane (W:MainWindow.xaml.cs:842-872) | **Present**: side-by-side `Split`s, sidebar 150 (110-260), list 340 (240-480), no more than 280 below 900 wide. Below 700 the list and detail take turns with Back; Webb has no list (D:window/mod.rs `lay_out`) | Hide control (T3) | P1 | M |
| List splitter | Drag or Left/Right 16 px, 300-480, remembered (W:MainWindow.xaml.cs:1117-1121) | **Present**: drag or Left and Right 16 px on the bar, saved in `store`, with the sidebar's too | Horizontal `Split` (T10); today's is vertical only | P2 | S |
| Each section keeps its place | Selection, list scroll, detail scroll, filter, draft, per section (W:SectionViews.cs:12-28, 77-145; docs/navigation.md) | **Present** for route, list scroll, filter and draft; a task behind another section stays open as it was, and an item's page stays scrolled as it was left: its page is kept, so there's nothing to restore | Scroll offsets (exist) | P1 | M |
| Back and forward | Per-window route history, 200 entries; Alt+Left/Right, mouse back/forward, stacked Back button (W:Core/NavigationHistory.cs, HistoryNavigation.cs:14-30) | **Present**: route history of 200 entries (D:route.rs), Alt+Left and Alt+Right, the mouse's buttons, Back when stacked | Route model; mouse buttons and Alt+Left (T15); TextArea takes Alt+Left today | P1 | M |
| Routes and links | `WebbRoute` parses every `#/` route; same-origin URLs become routes; others go to the OS (W:Core/WebbRoute.cs, TaskViews.cs:269-394) | **Present**: every route parses and is written, and a link on this server, however it's written, is a place here (D:route.rs `local_route`). A link leads to a section that's built, and anything else is copied | None for internal routes | P1 | M |
| External links | Launch default browser | **N/A**: no browser engine. Keep copying the link (D:window.rs:463-464) | | | |
| Copy link | Row menu and overflow; `<origin><route>` (W:MainWindow.xaml.cs:905-911) | **Present**: on every row's menu, the task's menu, and a button above any other page, `<origin><route>`, an Inbox row saying which kind it is as the other clients need (D:window/commands.rs) | Menu button (T7) | P2 | S |
| Window title | `#N Title – Webb` when open (W:TaskViews.cs:153) | **Present**: `#N Title – webb3` while a task is open | `Ui::set_title` exists | P2 | S |
| Window size and place | Saved per window key, clamped to display (W:MainWindow.xaml.cs:105-122) | **Missing** | Local storage; windowd position API unconfirmed | P2 | S |
| Error strip | Dismissible strip "Couldn't reach Webb" with Retry; "Showing saved content." when stale (W:MainWindow.xaml:38-40, SectionViews.cs:227-232) | **Present** (D:window/strip.rs): "Can't reach the server.", and "Showing saved content." if there's any, with Retry and Dismiss. What the machine said is its tooltip, not its words. Retry is F5's, and connects the streams at once. Dismissed, it stays away until something has worked. What failed once, such as an archive, is still on the status line | None | P1 | S |
| Multiple full windows | Ctrl+Shift+N; each has its own selection (W:App.xaml.cs:303-309) | **Missing** | `open_another`, `AnyWindow` (exists in working tree) | P2 | L |
| Pop-out task or Webb window | One per (server, account, target); 720×800; own title; shares draft; closes on sign-out (W:PopoutViews.cs, Core/PopoutRoutes.cs) | **Missing** | As above, plus shared drafts | P2 | L |
| Mica, title bar, caption buttons, High Contrast | WinUI and OS | **N/A**: windowd draws decorations; one theme | | | |

### 2.2 Task list

Exact rules are in section 5.

| Feature | Windows behavior | Dross status | Needs | Pri | Size |
|---|---|---|---|---|---|
| List data | `GET /api/sessions?kind=tasks or agents&archived=&limit=200`; live `session` events merged (W:MainWindow.xaml.cs:590, 392-407) | **Present**: all three modes, by `TaskFilter` (D:endpoints.rs); live rows go through `Matches`, and merge over a fetch in flight; what a filter's answer leaves out of the open task and of Show more stays. Show more asks with `before` | None | P0 | S |
| Apply `Matches` at render | Rule checked on every render, so live rows stay correct (W:Rules.cs:39-50) | **Present** (D:rules.rs, window/tasks.rs) | None | P0 | S |
| Modes | Tasks, Agents, Archived select (W:MainWindow.xaml:124-126) | **Present**: Tasks, Agents, Archived select, each with its own scroll (D:window/tasks.rs) | `Select` with changeable options (T4) | P0 | S |
| Machine filter | "All machines" plus each machine; filled once (W:MainWindow.xaml.cs:609-616) | **Present**: "All machines" plus each machine, marked if offline, kept up to date; on the server (section 9) | T4 | P0 | S |
| Harness filter | Rule supports it; no Windows control; web has "All harnesses" (web:SessionList.tsx:337-344) | **Present**: as the web, on the server | T4 | P2 | S |
| Text filter | Local filter on title, cwd, project and number; Ctrl+F focuses and selects; Esc clears then returns focus (W:MainWindow.xaml.cs:1073-1095) | **Present**: narrows locally at once and on the server after 200 ms; Ctrl+F focuses and selects; Esc clears, then leaves | `TextArea` placeholder (T5) | P0 | S |
| Groups | Needs you, Working, Stopped, Done, then disclosures Older tasks and Agent-created tasks (W:TaskViews.cs:48-54) | **Present**: all six, empty ones hidden (section 9), with counts. Older and Agent-created are disclosures, still listing the open task; Agent-created opens while filtering and a closed one has a dot for what's new, as on the web | List v2 headings with counts (T1) | P0 | M |
| Hierarchy promotion | Parent shows in Needs you or Working when a descendant does (W:TaskHierarchy.cs:38-47) | **Present** (D:rules.rs `Hierarchy`) | None | P0 | M |
| Subagent tree | "Subagents N" disclosure, nested rows, "Completed N" sub-disclosure, auto-opens for attention or selection, `GET /api/sessions?parent=&limit=200` (W:TaskViews.cs:63-112, TaskHierarchy.cs:52-82) | **Present**: a chevron on the row, its count in the detail, nested rows, "Completed N", auto-opens for attention or selection, `GET ?parent=`, loading and failure, ancestors open with a task | List v2 depth and disclosure (T1) | P0 | M |
| Row content | Dot, `#N Title`, age right with full date tooltip, project, machine chip in its color, harness mark, status in state color (W:MainWindow.xaml:149-169, TaskMetadataView.cs:47-98) | **Partial**: dot, `#N Title`, age right, full date and folder in the row's tooltip; `project · machine · harness · status · N subagents`, machine and status in their readable colors. No boxed chip or harness icon, which stay as 7.2 says | List v2 chips, icons, trailing text (T1) | P0 | M |
| Status words | "Needs approval", "Waiting for you", "Thinking", "Waiting on 2 tasks", "Waiting until 3:00 PM"… (W:Core/TaskPresentation.cs:11-26) | **Present** (D:rules.rs `task_status`, words.rs), in color. Clock times are labeled UTC, per section 9 | Clock time needs a time zone (L4) | P0 | S |
| Unread dot | Not working, and either activity newer than `seen[id]` (else install time) or `reviewed == false` (W:TaskViews.cs:60-61) | **Present** (D:rules.rs `unread`) | Local storage for `seen` (L2) | P1 | S |
| Archive and unarchive | Row menu; `POST /api/sessions/{id}/archive {archived}`. Done never empties otherwise (W:MainWindow.xaml.cs:952) | **Present**: on the row's menu; a failure is reported | Context menu on rows (T7), or a button in the task header at first | P0 | S |
| Archive warning for VM tasks | Web confirms "Archiving this task deletes its VM." Windows doesn't (web:SessionList.tsx:188) | **Present**: as the web, an `Alert` for a VM creating or ready | Dialog (T6) | P1 | S |
| Row context menu | Open in new window, Open in its own window, Copy link, Show/Hide subagents, Archive; on inbox rows, Complete (W:MainWindow.xaml.cs:929-958) | **Present**, but for new windows (2.1): Copy link on every row that leads somewhere, Show/Hide subagents and Archive on tasks, Complete on an open message; the Menu key and Shift+F10 too, from anywhere the keyboard is (D:window/commands.rs) | T7 | P1 | M |
| Previous and next | J, K, and command bar; skip headings; stop at the ends (W:MainWindow.xaml.cs:884-903) | **Present**: J, K, skip headings, stop at the ends, keep the keyboard. Up and Down the same. Enter goes on to the message box | List v2 scroll-into-view | P1 | S |
| New task button | `+` in the list header; Ctrl+N (W:MainWindow.xaml:113-115) | **Present**: beside the filter (D:window/tasks.rs) | | | |
| Mode cache and scroll | All three modes preloaded and restored instantly (W:TaskListCache.cs) | **Partial**: each mode keeps its scroll and fetches when chosen. No cache: a fetch is a request away, and its rows take about a millisecond here. Measure a real server first | None; measure first | P2 | S |
| Keep scroll on update | Reading position held across row changes until input (W:ListScroll.cs) | **Present**: what's at the top stays there by key (UI:list.rs `hold_top`) | List v2 key anchor (T1) | P1 | S |
| Batch updates | Live rows render at most every 100 ms (W:MainWindow.xaml.cs:158-167, 405-406) | **Present**: what arrives together shows once, at most ten times a second, and a list that would look the same isn't touched. On an M3 Ultra, unthrottled, 200 live rows a second took 55 to 280 ms of each second shown one by one, and 3 to 15 ms like this (D:examples/list_cost.rs). Not measured on the target | Key-based `set_rows` (T1); measure | P1 | S |

### 2.3 Task view: transcript

Everything here is `web:` code in Windows's WebView2.

| Feature | Windows behavior | Dross status | Needs | Pri | Size |
|---|---|---|---|---|---|
| Item kinds | user, agent, reasoning, tool, plan, compaction, notice (web:ItemView.tsx:1157-1194) | **Present** (D:api.rs, transcript.rs) | | P1 | S |
| Live text | `delta`, `streams`, `streamsEnded` on `/api/events?sessions=<id>`, merged by offset; streaming thinking and output in disclosures (web:SessionView.tsx:474-476, streams.ts) | **Present** (D:streams.rs, window/transcript_view.rs). Drawn at most once a frame, in its own section | | P0 | M |
| Activity line | "Thinking…", "Responding…" while working (web:SessionView.tsx:1309-1314) | **Present** (D:window/transcript_view.rs) | | P0 | S |
| Pending sends | Row per unconfirmed send: "Sending…", "Queued until the current step finishes", "Waiting for Codex to read this message", "Queued until compaction finishes", "Not delivered: …" (web:SessionView.tsx:1183-1280) | **Present** (D:pending.rs, transcript.rs `send_section`). A send shows as soon as it's pressed. Attachments show by name | | P0 | M |
| Unsend, Send now, Dismiss, Cancel delivery | `kind: unsend {messageId}`; `kind: interrupt {sendNow}`; restores text and files to the composer (web:SessionView.tsx:494-506, 1051-1083) | **Present**, as links on the send's row. Unsend restores the text; there are no attachments to restore yet | | P1 | M |
| Message timestamps | Relative `When` on every message and tool block; full date tooltip (web:ItemView.tsx:634-654) | **Present**: an age on each message and at the end of each run of tools, updated every 30 s, with the full date in UTC as a tooltip | | P1 | S |
| Copy message | Hover Copy on each | **Present** (D:transcript.rs:321-326) | | | |
| Code block Copy | Copies raw code (web:ItemView.tsx:67-75) | **Present** (D:markdown.rs:258-268) | | | |
| Markdown | CommonMark, tables, links, images by path | **Present**: tables stack above 6 columns as the web does (D:markdown.rs) | | | |
| Tags and envelopes | Trust by source; hidden, context, peer, unknown `webb3-*` (web:tags.ts) | **Present** (D:tags.rs, transcript.rs:118-206) | | | |
| Newer envelopes | `webb3-user-answer`, `webb3-user-action`, `webb3-user-completed`, `webb3-user-reply` as cards with links (web:ItemView.tsx:268-276) | **Partial**: all read as what they are, with links. An answered question is plain text: its question and answer aren't paired up, as the web does from `GET /api/inbox/{id}` | None | P1 | S |
| Tool rows | Kind, title, flag, chevron; input, diffs, output, exit code | **Present** (D:transcript.rs:737-813) | | | |
| Tool group panel | Runs of tools and thinking share one panel with one time (web:SessionView.tsx:1356-1369) | **Partial**: they share one time. No panel around them | `Block` indent and background | P2 | S |
| Agent action cards | `spawn_agent`, `send_message`, `wait_tasks`, `stop_task`, `message_user`, `ask_user`, `post`, `report`, `say`, `call_user`, Claude `SendMessage` (web:AgentTools.tsx:87-98, 342-367) | **Present** (D:transcript/agent.rs): all of them, as text. A message's proposal and reply box are the Inbox's, and aren't on the card here | | P1 | L |
| webb3 read tools as sentences | `list_tasks`, `read_task`, `notes_*`, `*_todo`… become a title and summary, never JSON (web:AgentTools.tsx:526-760) | **Present** (D:transcript/agent.rs), with their lists when opened and what they were given behind a chevron | | P1 | M |
| Task reports | Kind, linked title, first sentence, chevron (web:ItemView.tsx:658-677) | **Present** (D:transcript.rs:662-696) | | | |
| Peer messages | Card with linked sender, machine and harness, chevron (web:ItemView.tsx:537-568) | **Present** (D:transcript.rs:622-658) | | | |
| Answered questions | Options with the pick ticked; `SendUserFile` as sent files; next-step box with buttons (web:ItemView.tsx:1063-1131, NextStep.tsx) | **Present**, the next-step box's buttons as links | | P2 | M |
| Call cards | One card per call, status, summary, details (web:CallCard.tsx, callCards.ts; `GET /api/calls/{id}`) | **Partial**: readable text, not a card: each event a row, with its summary and who said what when opened. Webb's `say` is its own card. No status from `GET /api/calls/{id}` | None | P2 | M |
| Background tasks | "N background tasks running", output per task (web:BackgroundTasks.tsx) | **Present** (D:transcript.rs `background_section`) | | P2 | S |
| Inline questions and approvals | Cards scroll with the conversation; harness approval above the composer, with options and "Inbox: <id>" link (web:SessionView.tsx:1282-1295, 1318-1324) | **Present** (D:window/transcript_view.rs): real controls under the document, in the same view. Permissions without questions stay above the message box. No "Inbox: <id>": a permission's Inbox route leads back to this page | | P0 | M |
| Pictures | Thumbnails PNG, JPEG, GIF, WebP; click enlarges (web:util.ts:6, Lightbox.tsx) | **Partial**: PNG and JPEG thumbnails; click enlarges in a dialog, to the 640×480 that's kept. No GIF or WebP | GIF and WebP decoders | P1 | M |
| Attachment download | `/api/blobs/{sha}?name=`, native Save As (W:Platform/NativeAttachmentSaver.cs) | **Present**: a Download link under a file with bytes, saved as Files saves, and checked against its blob's id, which is its hash (D:transcript.rs `attachment`). A picture attached as a file has it too, since what's kept of the picture is small | | P1 | M |
| Shared file cards | `<webb3-file-card>` from links to `#/files/<id>`: name, details, Download (web:md.ts:33-37, fileCard.ts) | **Partial**: name leading to its page, size, who shared it and Download, at most 8 to a message, whose details are asked for as the message arrives (D:transcript.rs `file_card`). In messages, not yet in Inbox bodies or Notes, where the link still leads to the file's page. No preview on the card | None | P1 | S |
| Load earlier | Auto on scroll up, button, retry; keeps viewport (web:SessionView.tsx:515-585, 1150-1154) | **Present**: near the top of the view, and "Earlier messages", which also tries again | | P1 | S |
| History window | 1000 items; "Load newer", "Latest messages" (web:SessionView.tsx:1175-1178) | **Partial**: 2000 while following the end, past which the oldest go (measured: `examples/cost.rs live`), and up to 5000 scrolling back, where it stops. No "Load newer" | None | P2 | S |
| Jump to item | `?item=` pages back until found, centers, flashes; "That message isn't in this task." (web:SessionView.tsx:604-624) | **Present**, but for the flash: `Route::Task { item }`, by the server's `item` query | | P1 | M |
| Rebuilding history | `projecting` keeps the document, polls 2 s, "Loading history…"; epoch change resets (web:SessionView.tsx:231-244) | **Present**: keeps what's there, polls 2 s, "Loading history…" at the end of the transcript (D:window/task_view.rs) | None | P1 | S |
| Hidden presentation | `presentationHidden`: "Show earlier history"; `history=true` (web:SessionView.tsx:1148) | **Missing** | None | P2 | S |
| Scroll follow | Follows the end unless scrolled away; resumes on send; restores position by section button | **Present**: returning to a task finds its place; a task left at its end opens at its end | | P1 | S |
| Reviewed rule | Final reply counts as seen only when its end is in view for 800 ms with the page in front (web:review.ts) | **Present**: `section_rect` says where the reply's end is | | P0 | S |
| Webb display filter | Items hidden by Settings > Webb; linked item still shows (web:SessionView.tsx:970-973, webbDisplay.ts) | **Present** (D:display.rs, window/transcript_view.rs): any view of Webb's session applies it | | P0 | M |
| Find in conversation | Ctrl+F in the transcript: scans pages of up to 500 messages (user and agent text only), count, Prev/Next, wraps, Enter/Shift+Enter, 500-hit limit with "Earlier results" (web:ConversationFind.tsx) | **Present** (D:window/find.rs), Super-F or Ctrl-F, or the task's menu. Past 500 hits it stops, with no "Earlier results" | | P1 | M |
| Raw links | "Raw N" under a tool (web:ItemView.tsx:1024-1032) | **Missing** | No browser; show as text in a window | P2 | S |
| Copy conversation | All messages as Markdown (web:SessionView.tsx:1119-1124, ItemView.tsx:611-630) | **Partial**: what's loaded, from the task's menu | None | P2 | S |
| Export conversation | Link to `/api/sessions/{id}/export?format=atif`. WebView2 cancels downloads (W:TaskWebViewAdapter.cs:520-528), so this may do nothing on Windows; not run | **Missing** | Files grant | P2 | S |
| WebView2 bridge, CSP, cookies, frames | | **N/A**: no WebView; the transcript is native | | | |
| Prefetch and snapshots | Visible rows prefetched (2 at a time, 5 s, fresh 15 s), 6 snapshots, 3 retained documents (W:Core/TranscriptPrefetch.cs, TranscriptSnapshots.cs, SectionTranscripts.cs:12-13) | **Missing**: each open refetches | WebView2 cold start drove this; measure first | P2 | M |

### 2.4 Task view: header and metadata

| Feature | Windows behavior | Dross status | Needs | Pri | Size |
|---|---|---|---|---|---|
| Heading | `#N Title` (W:MainWindow.xaml:182) | **Present** (D:window.rs:683-685) | | | |
| Metadata row | Activity, machine chip, harness mark, cwd, git branch, model, tokens, cost (web:SessionView.tsx:1089-1103) | **Present** (D:window/task_view.rs): colored words rather than chips and marks, wrapping | | P1 | M |
| Parent and started-by links | "Parent session", "Started by #N" (web:SessionView.tsx:1104-1109) | **Present** | | P1 | S |
| Metrics | Request tok/s (pi only), context used/limit (web:HeaderMetrics.tsx) | **Partial**: context used and limit. No tok/s | None | P2 | S |
| Detail commands | Previous, Next, Open task on inbox rows; overflow Open in new window, Copy link; pop-out button (W:MainWindow.xaml:188-202) | **Present**, but for new windows and pop-outs: Previous item and Next item above what's open from a list, stopping at the ends, and Copy link above what has no menu (D:window/commands.rs). A task's menu has Find, Copy conversation, Copy link and Archive, the last with 2.2's warning. Open task is the link on an Inbox page | Multi-window | P1 | S |
| Task header context menu | Show subagents, Archive, when it has children (W:TaskViews.cs:236-250) | **Missing** | T7 | P2 | S |
| Conversation details | Dialog with the same row; hidden in the embedded view, so Windows doesn't show it (web:ConversationDetails.tsx, style.css:1320) | **N/A**: not in Windows; the row itself is the item above | | | |

### 2.5 Composer

| Feature | Windows behavior | Dross status | Needs | Pri | Size |
|---|---|---|---|---|---|
| Send | `POST /api/sessions/{id}/commands {kind:"send",payload:{content,delivery:"auto",pastes?},clientMessageId}` (W:ComposerViews.cs:269-277) | **Present** (D:net.rs:161-164) | | | |
| Resume ended task | Send allowed when ended; "Sending will resume this task." (W:ComposerViews.cs:132-136) | **Present** (D:rules.rs `composer`, window/task_view.rs) | None | P0 | S |
| Queue and steer | No separate control: every native send is `delivery:"auto"`, and the daemon decides. `can.steer` and `can.queue` are in the model, unread by any view (W:Models.cs:79-80). A send during a turn shows as queued, with Send now when `can.sendNow` (web:SessionView.tsx:1243) | **Present** for `delivery:"auto"`, by `Request::Send` and `Request::SendMessage` (D:net.rs). Queued display is under pending sends | | | |
| Enter and Shift+Enter | Enter sends, not on key repeat; Shift+Enter newline (W:ComposerViews.cs:157-170) | **Present**: the repeat guard is `TextArea`'s (D:window/composer.rs) | | | |
| Stop | Takes Send's place when running and the box is empty; `{kind:"interrupt",payload:{}}`; disabled 600 ms after a send so a double press can't stop it (W:ComposerViews.cs:126-130, 294, 328-344) | **Present**, with a failure noted and waiting while a Stop is pending (D:window/composer.rs, pending.rs). A task that can't be sent to keeps Stop alone | | | |
| Per-task draft | Text kept per server and task, restored on switch (W:SectionTranscripts.cs:278-290) | **Present**, on disk, with its pastes and files (D:window/composer.rs, store.rs) | | | |
| Draft on disk | Atomic checkpoints, tombstones, 400 ms debounce (W:Core/DraftCheckpointStore.cs, ComposerViews.cs:39-67) | **Present**: atomic, 400 ms after a change, removed once empty, and at once before a send (D:store.rs). A second checkpoint store didn't earn its place: `Store` and its writer already coalesce, and an emptied draft is the newest write | | | |
| Multi-window draft sharing | Versioned merge, "Changed in another window." (W:Core/SharedDraft.cs, SharedDraftViews.cs) | **Missing** | Only with multiple windows | P2 | M |
| Unconfirmed send | Failed response keeps the draft locked; "Delivery isn't confirmed."; Check delivery retries the same ID; 4xx unlocks (W:ComposerViews.cs:306-321, 118-140) | **Present**, across a restart (D:window/composer.rs, `News::SendFailed` and `News::SendRefused`) | | | |
| Model, effort, permissions | Selects, with current value kept when unknown; `{kind:"configure",payload:{model?,effort?,permissionMode?,fastMode?}}` patch of changed fields only (W:ComposerViews.cs:351-399, Core/TaskSettings.cs:21-36) | **Present** (D:window/composer.rs, task_settings.rs) | | | |
| Fast mode | Toggle when model and task allow (W:MainWindow.xaml:234-236) | **Present**, a `Checkbox` (D:window/composer.rs) | | | |
| Attach files | Picker; image 5 MB, file 25 MB, message 50 MB; `POST /api/blobs {mediaType,data}`; parts `{type:"image" or "file",blob,mediaType,name}` (W:ComposerViews.cs:472-501, Core/WebbClient.cs:317-323) | **Present**, by `FileDialog` over the `files` grant, one file at a time, with progress. Drafts keep where a file is, and read it when it's sent (D:net.rs, window/composer.rs). BMP, TIFF and the like go as files: nothing here encodes PNG | | | |
| Attachment cards | Name, size, thumbnail, open viewer, remove (W:AttachmentViews.cs) | **Present**: PNG and JPEG pictures and text files open (D:window/composer.rs, L9) | | | |
| Image paste | Clipboard image becomes `Pasted image.png` (W:ComposerViews.cs:519-529) | **N/A** for now: Oscar's clipboard is UTF-8 text only (TOOLKIT.md) | | | |
| Large paste folding | Over 800 chars (normalized) or more than 2 line breaks becomes `[Pasted text #N +M lines]` and a chip with Open, Edit in message, Remove; expanded at send with `pastes` UTF-16 ranges; 1,000,000 limit (W:Core/ComposerPastes.cs, ComposerViews.cs:530-552) | **Present** (D:pastes.rs, window/composer.rs). A paste too long for the box's 64 KiB stays folded rather than be cut by Edit in message | | | |
| Drag and drop | New-task page only (W:NewTaskViews.cs:374-381) | **N/A**: windowd has no such message | | | |
| IME guard | Enter during composition doesn't send (W:ComposerViews.cs:162) | **Present**: the composer runs in the window server and takes the key before it reaches the box (TOOLKIT.md) | | | |
| Peer and queue notes | Web only: "Claude sees this as a message from another session.", "Delivered when this thread is open in Codex." Windows has the fields, doesn't show them (web:SessionView.tsx:1668-1669) | **Present** (D:window/composer.rs) | | | |

### 2.6 Inbox

| Feature | Windows behavior | Dross status | Needs | Pri | Size |
|---|---|---|---|---|---|
| Snapshot | One process-wide controller; `GET /api/inbox` and `GET /api/permissions` together on `hello`, `resync`, `inbox`, `permission`, coalesced; last-good kept (W:Core/InboxCount.cs) | **Present**: `inbox` and `permission` fetch only those two, one fetch at a time, and they change together; `hello` and `resync` are the full refresh. What was there stays if that fails, and it says so (D:window/mod.rs `refresh_inbox`) | None | P1 | S |
| Badge count | Items open and either unseen or `waitsOnUser`, plus items `notified` and unseen, plus pending permissions (W:Rules.cs:5-6, Models.cs:150) | **Present** (D:rules.rs `badge_count`) | None | P0 | S |
| List | "Needs you N": items then permissions; "Nothing waiting."; "History N" disclosure with "Show more" (W:InboxViews.cs:18-35) | **Present**, with no heading over nothing (section 9) (D:window/inbox.rs `rows`) | List v2 | P0 | S |
| Row text | Heading (question text, `needs`, else first meaningful line, skips boilerplate like "Summary"), max 160; preview max 280; `From · kind`; age at the far end (W:Core/InboxPresentation.cs:17-42, InboxViews.cs:36-43) | **Present** (D:rules.rs `inbox_content`, window/inbox.rs). Vectors from W:Webb.Core.Tests/InboxPresentationTests.cs | List v2 multi-line (T1) | P1 | S |
| Unread dot | `open or notified, seenAt == null` (W:Rules.cs:7) | **Present** (D:rules.rs `shows_unread_dot`) | | P1 | S |
| Mark seen | Visible rows in the on-screen list (`POST /api/inbox/seen {ids}`), not notifications (W:InboxViews.cs:72-82) | **Present**: rows `visible_keys` says show, with the Inbox on show in the focused window, once for each revision. As nothing says when a list scrolls, it looks every 250 ms while something unseen is off screen (D:window/inbox.rs `look`) | List v2 visible rows (T1) | P1 | S |
| Entry selection | Explicit entry reselects the newest need if the previous one closed; never on a decision or live event; wide windows auto-select the first (W:Rules.cs:11-19, MainWindow.xaml.cs:684-685) | **Present** (D:window/inbox.rs `entry`) | None | P1 | S |
| Closed under the page | A read notification stays open after another client reads it (W:InboxViews.cs:186-207); other items clear | **Present**, for every kind: the page stays, with what it showed. What's typed and chosen stays with the keyboard and caret, says "This was closed. It can't be answered now.", and what can't work is disabled. Fields stay editable, so that typing isn't cut off and what's typed can be copied or cleared. A question or need whose task can still take messages offers Send to task, by `Request::Send`, which is past Windows (D:window/inbox.rs) | None | P0 | M |
| Half an answer | Kept per item while running | **Present**, past Windows: per item in the store's drafts, past leaving, closing, History and a restart, and gone once it's sent or cleared. A secret is never kept (D:window/inbox.rs) | None | P0 | S |
| After an answer | Detail clears; no auto-advance (W:InboxViews.cs:392-406) | **Present** (D:window.rs:530) | | | |
| Message | Markdown; "Complete" `{action:"dismiss"}` (W:InboxViews.cs:270) | **Present**: Markdown in a `Document`, links work, "Complete" (D:window/inbox.rs) | Use `Document` for the body | P0 | S |
| Notification | State `notified`: "Mark read" `POST /api/inbox/seen {ids:[id],expectedRevision}`; 409 kept on screen (W:InboxViews.cs:186-207, 224-228) | **Present**: "Mark read" with its revision; a 409 is reported and it stays on screen (D:window/inbox.rs) | None | P1 | S |
| Need | Suggested replies as buttons; own reply with Send; "Complete" becomes "Send reply" with text; Enter sends; `{action:"reply",text}` (W:InboxViews.cs:304-363, Core/NeedReplyController.cs) | **Present**. A failed send keeps the words and says why. Half a reply is kept in memory while other items are open (D:window/inbox.rs) | Hide or relabel | P0 | S |
| Question | Markdown text, options, Other, Answer, Skip; multi-select (W:InboxViews.cs:425-470) | **Present**: one choice is a `RadioGroup`, any number are `Checkbox`es, and a set of questions is one form. Answer says what's missing and goes to it. What's half answered comes back with the item, and survives a live change (D:window/questions.rs) | Checkbox (T2), per-question field | P0 | M |
| Secret answer | Masked field (W:InboxViews.cs:448-456) | **Present**: `TextArea::secret`, no copy, cleared when sent whatever comes of it, and not kept while another item is open (D:window/questions.rs) | Secret field (T5) | P0 | S |
| Question pictures | Overview under text (max 360 high), thumb per option (72), click enlarges and picks nothing; `GET /api/blobs/{sha}`; 24 cached (W:QuestionPictures.cs) | **Present**: `Image`, and enlarged in a `Dialog`, up to what's kept of a picture, 640×480. PNG and JPEG only (L9): others show their words. Options with pictures are `Checkbox`es that clear each other, as on Windows. Nothing is cached past the open item (D:window/questions.rs) | Image control (T8) | P1 | M |
| Option description | Tooltip on option; web shows it inline (W:InboxViews.cs:442, web:Questions.tsx:93) | **Present**: a quieter line under the option (D:window/questions.rs) | Show inline, no tooltip needed | P1 | S |
| Approval | "Tool approval", text, tool, machine, per-field before/after disclosures; Allow, Deny (W:InboxViews.cs:274-300, 250-254) | **Present**, as plain text, never Markdown (D:window/inbox.rs `approval_blocks`) | `Document` rows | P0 | M |
| Permission | Tool, Markdown summary, questions, buttons from `options` (`{decision: option.kind, answers}`); opens as an inbox item (W:InboxViews.cs:407-424) | **Present**: its own page in the Inbox, as on Windows, and still on its task's page. Allowing needs its questions answered, and denying doesn't (D:window/inbox.rs, task_view.rs) | Same form as questions | P0 | M |
| Empty options | "Answer in the Claude app." (web:SessionView.tsx:1397-1404) | **Present**: "Answer in the Claude app.", and no buttons | None | P1 | S |
| Proposal | Target line, prompt read-only with Edit, button with label; `POST /api/inbox/{id}/run {prompt,clientMessageId}`; states Sending…, "Sent to #N", "<label> again", Check, "Not delivered"; polls `GET /api/commands/{id}` at 1 s (W:InboxViews.cs:241-248, 516-618; Core/ProposalRunner.cs) | **Present**: a lost answer is checked with the same id, and a 4xx is final (D:window/proposal.rs) | `TextArea` read-only (T5) | P1 | M |
| Call history | Disclosure with state and transcript (W:InboxViews.cs:215-223) | **Present** (D:window/inbox.rs) | `Document` | P2 | S |
| Closed item | Outcome and time, questions with answers, note, reply; no actions (W:InboxViews.cs:229-240, Models.cs:154-164) | **Present**, leaving out what a secret question was answered with (D:rules.rs `outcome`, window/inbox.rs) | None | P1 | S |
| History pages | `GET /api/inbox?state=closed&limit=30&before=<next>`; opaque cursor; starts collapsed (W:InboxViews.cs:57-71, Rules.cs:86-138) | **Present**. A link or a refused answer to something closed opens it there (D:window/inbox.rs) | List v2 action row | P1 | S |
| Link to task | Title is a link; Open task; Ctrl+O (W:InboxViews.cs:150-179) | **Present**: `Button::link` with the task's name, and Ctrl+O (D:window/inbox.rs) | Link-styled button (T12) | P1 | S |
| Urgency | In the model; no Windows view uses it (W:Models.cs:133) | **Missing** (matches) | | P2 | S |
| Answered already | The server's words in the status strip; a 409 on a read keeps the detail (W:InboxViews.cs:186-207, srv:inbox.rs:1408, 1676) | **Present**: the words stay on the page, and it asks after the item and shows how it ended, or what it says now (D:window/inbox.rs `answer_failed`) | None | P1 | S |

### 2.7 To-dos

| Feature | Windows behavior | Dross status | Needs | Pri | Size |
|---|---|---|---|---|---|
| List | To-dos button in Inbox header; New To-do; one button per open entry `ref · title`; `GET /api/actions?status=open` (W:InboxViews.cs:696-705) | **Present**: the rows take the list beside the page while To-dos are open, so that keys walk them as any list's (D:window/todos.rs) | None | P1 | S |
| Detail | `ref · status · priority`, Markdown details, Next step (W:InboxViews.cs:620-634) | **Present** (D:window/todos.rs) | None | P1 | S |
| Proposal | "Blocked by …"; "Send next step to" linked tasks or New task; "#N is waiting for your answer." with Open it; prompt; Send or Start task; `POST /api/actions/{id}/run {prompt,clientMessageId,task or start}` (W:InboxViews.cs:635-685) | **Present** (D:window/todos.rs, proposal.rs) | T4, Dialog (T6) | P1 | M |
| Start chooser | Dialog: Machine, Agent, Folder, Model, Reasoning effort, Permissions, Fast mode, Prompt (W:TaskViews.cs:427-485) | **Present**, starting from the `start` the server suggests, which Windows doesn't use (D:window/todos.rs `ChooserFields`) | T6 | P1 | M |
| Complete | `POST /api/actions/{id} {status:"done"}` (W:InboxViews.cs:686-691) | **Present** (D:window/todos.rs) | None | P1 | S |
| New | Dialog Title, Next step; `POST /api/actions {title,nextStep}` (W:InboxViews.cs:706-717) | **Present**: the form waits for a title (D:window/todos.rs) | T6 | P1 | S |
| Edit | Not in Windows; the web edits every field (web:Register.tsx:346-422) | **Present** for Title, Next step and Details: `POST /api/actions/{id}` with what changed (D:window/todos.rs) | T6 | P1 | S |
| Merge, delete | In the client; no view calls them (W:WebbClient.cs:259-260); web has them (web:Register.tsx) | **N/A** for parity with Windows | | | |

### 2.8 New task

| Feature | Windows behavior | Dross status | Needs | Pri | Size |
|---|---|---|---|---|---|
| Page and drafts | Bottom composer page; leaving keeps text, files, options; saved to disk (W:NewTaskViews.cs:37-99) | **Present** (D:window/new_task.rs, store.rs) | | | |
| Machine | Select; hidden and VM machines excluded; offline disabled "(offline)"; last used; live updates, deferred while a popup is open; rechecked on Start (W:NewTaskViews.cs:530-559, 601-605, 420-428) | **Present**. `Select::set_options` is safe under an open popup, so nothing's deferred. No fresh read on Start: the list stays current from the stream, and the server refuses an unknown machine (D:window/new_task.rs) | | | |
| Agent | claude, codex, pi filtered by `harnesses`; per-machine memory (W:NewTaskViews.cs:285-288) | **Present** (D:window/new_task.rs) | | | |
| Folder | There's no project picker. Text with suggestions: recent project roots from `GET /api/machines/{id}/folders` (srv:api.rs:404-413), and `GET /api/machines/{id}/dirs?path=` after a slash; first recent prefilled (W:NewTaskViews.cs:292-326) | **Present**, with a list under the field rather than a popup: Down moves into it, Enter or a click chooses, Esc puts it away. A folder is asked for once per editing (D:window/new_task.rs) | | | |
| Model, effort, permissions, fast | Offered per machine and harness; remembered per place; defaults from `AgentModels` (W:NewTaskViews.cs:219-249, Core/TaskSettings.cs:7-20) | **Present** (D:window/new_task.rs) | | | |
| New VM | "exe.dev (new VM)" when `GET /api/vm-hosts` lists it; Git URL; Terminate when complete; `vm:{host,git,terminate}` (W:NewTaskViews.cs:121-123, 441, 602) | **Present** (D:window/new_task.rs) | | | |
| Message | Enter starts; pastes and attachments as in the composer (W:NewTaskViews.cs:594-599) | **Present**, by the same `Editor` (D:window/composer.rs). Drag and drop is N/A (L11) | | | |
| Start and follow | `POST /api/sessions`; request saved first; `GET /api/commands/{id}` every 500 ms; on restart `GET /api/start-requests/{clientMessageId}` only, never resubmits (W:NewTaskViews.cs:408-523, Core/TaskStartReconciliation.cs) | **Present** (D:start.rs, window/new_task.rs). One difference: if `start-requests` says 404, the form goes back and the same request keeps its id, where Windows stays locked | | | |
| Check start | Shown while a start is unresolved (W:NewTaskViews.cs:138, 204) | **Present** (D:window/new_task.rs) | | | |
| Claude sign-in hold | `state:"held"` with `result.claudeAuth`; Retry or Use saved login, `POST /api/commands/{id}/retry-claude-auth {useSavedLogin,clientMessageId}` (W:Models.cs:195-212, NewTaskViews.cs:462-484) | **Present** (D:api/live.rs, window/new_task.rs) | | | |
| Hand-off | "Starting task…", `WaitForSessionAsync` 5 s, then opens (W:NewTaskViews.cs:382-407) | **Present**: only if the page is still on show, and otherwise Open task offers it (D:window/new_task.rs) | | | |

### 2.9 Files

| Feature | Windows behavior | Dross status | Needs | Pri | Size |
|---|---|---|---|---|---|
| List | `GET /api/files?q&kind&before&limit`; `{files,more}`; search debounced 200 ms; type select with 8 kinds; rows name, `size · type · uploader`, time (W:FilesViews.cs:34-112, Core/SharedFiles.cs:26-68) | **Present** (D:window/files.rs), and Escape, Ctrl+F, and on a row's menu, with its link, Download | | P1 | M |
| Pages | Load more `before=<last id>`; refresh merges (W:SharedFiles.cs:71-77) | **Present** (D:files.rs `merge`) | | P1 | S |
| Live updates | `file` event when Files is showing (W:MainWindow.xaml.cs:414) | **Present**, and `resync` | | P1 | S |
| Details | Page from `GET /api/files/{id}`: name, size, type, uploader, machine, task link, note | **Present**. Times in UTC, as elsewhere. A note shows up to 600 bytes | | P1 | S |
| Preview | Webgander in a sandboxed frame: PDF, Office, HTML, video, audio, ZIP, images, text (docs/files.md:57-69) | **N/A** for most: no browser (L8). **Present** for text, Markdown and PNG/JPEG: the first 256 KiB of text, said to be so (24 ms to show on an M3; measure on the target), and pictures to the 640×480 that's kept | | P1 | M |
| Download | Save dialog, streamed `GET /api/files/{id}/content`, size and SHA-256 checked, temp file then rename, progress with Cancel, file name sanitized (W:FilesViews.cs:205-306, SharedFiles.cs:146-193) | **Present** (D:files.rs, net.rs, window/saves.rs): to the `files` directory by `FileDialog`, streamed in pieces of 60 KiB of which at most 4 wait for the disk (tests/download_memory.rs), SHA-256 by `ring`, up to 3 at once. Windows doesn't resume, so nothing here does, though the server takes ranges. `test-qemu.py --webb3-files` under KVM on voyage: 2200 MiB in a guest of 2 GiB, whole with its hash right, at 18 MiB/s, and over TLS 1024 MiB at 30 MiB/s, with an event bringing a request within 23 ms meanwhile. In a run of 256 MiB, 11.7 of 12.6 s were spent in writes to the service. Not run on hardware | | P1 | L |
| Mark of the Web | Zone.Identifier | **N/A**: Windows only | | | |

### 2.10 Search and the board

| Feature | Windows behavior | Dross status | Needs | Pri | Size |
|---|---|---|---|---|---|
| Search | Title-bar field; Ctrl+K or Ctrl+E; `GET /api/search?q=` `{hits:[{sessionId,itemId,snippet,title,harness,lastActivityAt,kind,ord}]}`; rows in Tasks titled "Search"; opens at the item; 20 cached; `#/search?q=`; snippet markers `\u0001`,`\u0002` stripped (W:MainWindow.xaml.cs:993-1012, SectionViews.cs:195-196) | **Present** (D:window/search.rs): a field above the sections, Super or Ctrl with K or E. As on the web it searches once typing pauses for 250 ms, and typing more stays one place for Back. Results take the task list's place, with what matched in color, and open at their item. Tasks in the sidebar goes back to the list. The last results are kept for Back; no cache of 20, as nothing has shown it's needed | Jump to item (T9) | P1 | M |
| Board | No sidebar entry; `#/board/<id>` opens a thread with a Reply box; New post dialog (W:TaskViews.cs:526-581) | **Present** (D:window/board.rs): no sidebar row, a link leads there; the list, threads, a kept reply draft, and New post, which stays open until the post has gone. No attachments | Dialog; low use | P2 | M |

### 2.11 Servers, sign-in, notifications, presence, calls, updates

| Feature | Windows behavior | Dross status | Needs | Pri | Size |
|---|---|---|---|---|---|
| Sign-in | System browser, PKCE, `webb3://signed-in`, `POST /auth/app/token` (W:Platform/BrowserSignIn.cs) | **N/A**: no browser. Device key from a boot grant (D:bin/oscar-webb3.rs:93) | L1 in section 7 | | |
| Sign-out | Confirm; `DELETE /api/devices/{id}`; `POST /api/logout`; clear (W:App.xaml.cs:130-151) | **N/A**: `/api/logout` would revoke the boot key and nothing on the machine can make another. A pasted key can be forgotten, on Servers, and stays good on the server | | | |
| Key rejected | Only a 401 signs out (W:WebbClient.cs:115-122) | **Present**: a 401 signs out; a 403 says the request was refused, and a stream goes on being retried (D:http.rs, net.rs) | None; a 403 isn't a signed-out key | P1 | S |
| Credential store | DPAPI per server | **N/A**: DPAPI. The boot key is an init-time memory object, and a pasted key is a plain file under the program's `files` grant, as the boot key is on the disk | | | |
| Server profiles | Saved list, Switch, Add, Remove; each with its own token, install id, seen map, section (W:ServerProfiles.cs, Core/ServerProfiles.cs) | **Present**: the boot server, and others by a pasted key in `.webb3/servers.json`; drafts and so on are per server (D:servers.rs, window/settings/servers.rs). No install id, as there's no device registration | | P2 | M |
| Device registration | `POST /api/devices` once per launch and on change (W:App.xaml.cs:105-129) | **Missing** | Server rejects any platform but `ios`,`mac`,`windows`,`web` (srv:notify.rs:550) | P2 | S |
| Presence | `PUT /api/presence {deviceId,conn,state,items,idle,locked}`, 1 s debounce, heartbeat from the reply, `closing` on exit; only rows actually on screen (W:Presence.cs, Core/Notifications.cs:55-62) | **Present** (D:window/presence.rs, which says exactly what's reported): `foreground` with the focus, else `background`, as a window can't tell it's minimized or covered. Items are Inbox rows by `List::visible_keys`, what's open on the page, and what a task's page shows. `idle` is since this window's last input, as there's no idle counter for the computer. `locked` isn't said | `deviceId` may be omitted, as a browser tab does (srv:alerts.rs:804-807); visible rows (T1) | P1 | M |
| Native notifications | `/api/events?list=1&device=&conn=` carries `notify`, `withdraw`, `notifications`; toasts tagged by key; `POST /api/notifications/displayed` (W:Webb.Windows/Notifications.cs, Core/Notifications.cs) | **N/A**: no notification service on Oscar. The Inbox count and list cover it. An in-window strip is possible; not needed for parity | | P2 | M |
| Quiet hours | Server setting; see Devices in section 4 | **Present**: section 4.3 | | P2 | S |
| Tray, taskbar badge | Win32 tray with count; close to tray (W:NativeTray.cs, Notifications.cs:107-115) | **N/A**: no tray or dock badge in windowd | | | |
| Single instance, protocol activation | (W:App.xaml.cs:254-263) | **N/A**: the launcher starts programs; `open=<number>` covers one deep link (D:bin/oscar-webb3.rs:97, 145-155) | | | |
| Calls | Call Webb, call bar, mute, mini window, WebRTC in a hidden WebView2 (W:Platform/NativeCallService.cs, SettingsViews.cs:246-276) | **N/A**: no WebRTC or browser; apps have no audio path | | | |
| Updates | MSIX and App Installer (W:Platform/NativeUpdates.cs) | **N/A**: `tools/ship.py` | | | |
| Failure log | `failures.ndjson`, content-free (W:Core/ClientFailureLog.cs) | **Partial**: `println!` of counts and errors (D:bin/oscar-webb3.rs:135-144) | | P2 | S |
| Exit | Exit Webb, Ctrl+Q; saves drafts; call guard (W:App.xaml.cs:683-715) | **Present**: closing the window or Super+Q quits, and saves drafts; there are no calls to guard | | P2 | S |

### 2.12 Keyboard

`Key` has no function keys, Menu key or mouse back and forward (T15). Oscar's primary modifier is Super, with Ctrl also
accepted (`Mods::shortcut`). Shortcuts below reach the app through `Event::UnhandledKey`, which fires when a focused
`TextArea` returns `Handled::No` for an unknown combination (UI:text_area.rs key).

| Shortcut | Windows (W:MainWindow.xaml.cs:194-206, 1021-1060) | Dross | Needs | Pri | Size |
|---|---|---|---|---|---|
| Ctrl+1..5 | Inbox, Webb, Tasks, Files, Notes (W:Rules.cs:28) | **Present** (D:window/keys.rs), with the keyboard in the section's list. A layout that needs Shift for digits, as AZERTY does, doesn't have these | None | P1 | S |
| Ctrl+K, Ctrl+E | Focus search | **Present**, with what's there ready to replace | None | P1 | S |
| Ctrl+F | In a transcript, Find; in Tasks, the filter; in Files, search | **Present**: in Tasks, the filter, also from what a search found, unless the keyboard is in the conversation, where it's Find. In Files, its search | None | P1 | S |
| Ctrl+N | New task, but not on Scouts | **Present** | None | P1 | S |
| Ctrl+Shift+N | New window | **Missing** | Multi-window | P2 | S |
| Ctrl+, | Settings | **Present** | None | P1 | S |
| Ctrl+O | Open task from an inbox item | **Present** (D:window/inbox.rs) | None | P1 | S |
| Ctrl+Q | Quit | **Present** | None | P2 | S |
| J, K | Next and previous row, not in text fields | **Present**, as 2.2 says. Enter on an Inbox row goes on to what answers it, and letters never answer (D:window/inbox.rs) | None | P1 | S |
| Esc | Clear filter; back when stacked; close Find; back in Settings | **Present**, in that order of who gets it first: the search field and the filter clear, then give the keyboard back; Find closes; Settings goes back through its pages and from adding a machine; stacked goes back to the list (D:window/keys.rs) | None | P1 | S |
| Alt+Left, Alt+Right, mouse buttons | History | **Present** | T15 | P1 | S |
| F5, F6, Shift+F6, Shift+F10 | Refresh, next and previous pane, context menu | **Present**: F5 is what the stream connecting does, and connects it now. F6 goes through search, the sections, the list, what's open and the message box, skipping what has no room | T15 | P2 | M |
| Ctrl+Shift+C, M, E | Call controls | **N/A**: no calls | | | |
| Page Up, Page Down | Scroll | **Present** (D:window.rs:362-367) | | | |
| J, K, and every key above, from a text box | Letters are typed, and the rest work | **Present**: tests/finding.rs has a test for each, in a list and in a message box. This device lists them, with Super as the modifier and a line saying Ctrl works too | None | P1 | S |

## 3. The Webb tab

**What it is.** Webb is the user's one resident agent, a long-running session the server starts and keeps
(docs/webb.md). The Webb tab is its conversation, not a list: one transcript with a message box. Notes and Scouts are
separate sections nested under it in the sidebar, each with its own list.

Built in D:window/webb.rs, notes.rs and scouts.rs, with the rules in D:webb_rules.rs and D:display.rs. Webb's chat is the
task page, opened by `TaskPage::open_webb`, so it has the same transcript and message box as any task.

### 3.1 Sidebar item

- Second item, taller (53 against 43), with a purple filled mark and a larger semibold purple name (W:MainWindow.xaml:79-85, Sidebar.cs:102).
- Numeric unread badge. Notes and Scouts fold under it behind a chevron. The fold is remembered as `WebbCollapsed`
  and activating Webb itself doesn't change it (W:MainWindow.xaml.cs:89-91, SectionTranscripts.cs:357-368).
- Ctrl+2 opens it; Ctrl+5 opens Notes; Scouts has no shortcut (W:Rules.cs:28).

| Feature | Windows behavior | Dross | Needs | Pri | Size |
|---|---|---|---|---|---|
| Sidebar item | As above | **Present**: its mark in purple, its name bold, its count and its fold (D:window/sidebar.rs). It isn't taller than the rest. Ctrl+2 and Ctrl+5 are with the keys (2.12) |  | P0 | S |

### 3.2 The chat (`LoadWebbAsync`, W:TaskViews.cs:497-525)

Single page: the list pane is removed and the detail takes the whole width (W:MainWindow.xaml.cs:850-865). Previous and Next
are hidden.

```
GET /api/webb
→ { configured, machine, online, session, scouts: [...], calls, unread }

session != null  → show that task's transcript with pane=webb, title "Webb"
                   (a refresh must not re-navigate the chat already showing)
session == null:
  !configured           → "Webb isn't set up on this server."
  configured && !online → "Webb's machine is offline."
  configured && online  → "Webb is ready to start." + [Start Webb]
                          POST /api/webb/start {}, wait 1 s, refresh
```

Refresh triggers: `hello`, `resync`, `machine` and the rest of the refresh set on the list stream; in a Webb pop-out, every
`session` event (W:MainWindow.xaml.cs:391, 414). The web reloads on `session` only while it has no session yet
(web:Webb.tsx:29), which is the cheaper rule.

What `pane=webb` changes in the task view:

- The transcript column is narrower and centered, and the head has no title (web:style.css:1009-1012).
- The composer is the normal one. `canSend` follows the same rule, so an ended Webb resumes on send.
- The conversation find shortcut stays with the transcript even outside Tasks (W:MainWindow.xaml.cs:1043-1047).

**A link to Webb's own session goes to the Webb tab.** Before opening a task route, Windows asks `GET /api/webb` with a
3 s timeout. If `status.session == id`, the route becomes `#/webb?item=`. On timeout it opens as a task
(W:TaskViews.cs:254-265, and row selection at W:MainWindow.xaml.cs:782-799). Without this, Webb would open in two
places and the read marker would never move.

### 3.3 The display filter

Settings > Webb chooses what its thread shows. It's per server, and every client applies it. This runs only when
`isWebb(session)`, that is `session.ext.agent.name == "webb"` (web:webbDisplay.ts:41-44). Note this is narrower than `IsAgent`.

```
shows(d, c)  = d.internal && d.categories[c] != false
hidden(item) = isWebb && category(item) != null && !shows(d, category(item))

The item a link named, and the active Find hit, always show (web:SessionView.tsx:973).
Streaming: reasoning hides with "thinking", output with "tools" (web:SessionView.tsx:1084-1085).
Pending sends and failed wakes hide by textCategory of their text.

category(item):
  reasoning                                   → thinking
  toolCall:
    next-step box (name ends ccd_turn__wrap_up, completed) → null
    tool.kind == "ask"                        → null
    tool.name == "SendUserFile"               → null
    name = agentTool(call), where server is "webb3" or "plugin_webb3_webb3",
           and name is the part after the last "__"
    name in message_user, ask_user, say, call_user → null
    failed = status failed or declined, or data.status == "held"
    name in spawn_agent, retry_start, stop_task,
            create_scout, update_scout, pause_scout, resume_scout, remove_scout
                                              → failed ? null : starts
    name in send_message, post                → failed ? null : messages
    anything else                             → tools
  userMessage → textCategory(joined text, hasNonTextPart, item.sender present)
  anything else → null

textCategory(text, files, fromWebb3):
  files                                       → null
  segments = tags(text, fromWebb3)
  any plain segment with non-blank text       → null   (the user's own words always show)
  tags = tagged segments except webb3-note; none → null
  first tag:
    webb3-task-notification: status in failed, needs_approval, needs_input → null, else reports
    webb3-scout-report                        → reports
    webb3-wake, webb3-heartbeat, webb3-review, webb3-todo-due → events
    webb3-message, webb3-task, cross-session-message, agent-message → messages
    webb3-post with kind != "user"            → messages
    otherwise                                 → null
```

`GET /api/settings/webb` before the thread renders; reload on `settings` when `key != "webb-read"`. The web caches the last
choice to avoid a flash (web:webbDisplay.ts:100-117). Dross needs local storage for that (L2); until then show all and
apply on load.

| Feature | Windows behavior | Dross | Needs | Pri | Size |
|---|---|---|---|---|---|
| Open Webb's session | As above | **Present** (D:window/webb.rs): the whole width, headed Webb, lines kept to 780 (`Document::most_width`), as is the message box (`Column::most_width`). Looking again doesn't move a chat on show |  | P0 | S |
| Not started, offline, not set up | Three states and Start Webb | **Present**: the three states and Start Webb, which looks again a second later. If the server can't be asked, what went wrong and Try again |  | P0 | S |
| Display filter | Rules above | **Present** (D:display.rs). The setting comes from `Shared::webb_display`, asked for before the chat's first page, so nothing shows that it hides. The item a link names shows |  | M |
| Thinking in the thread | Needs `reasoning` items (`KINDS` omits them) | **Present** | | P1 | S |
| Route redirect to Webb | 3 s check | **Present**, with no wait: Webb's session is known from connecting on, and from any row that says Webb has moved. A task opened before that's known moves to the tab when it is, and Back doesn't return to it. With no answer it stays a task |  | P1 | S |
| Call Webb button | Footer, enabled when `status.calls` | **N/A**: no audio path or WebRTC | | | |
| Call cards in the thread | `webb3-call` and `webb3-call-ended` as one card | **Partial**: separate rows, readable as who said what (D:transcript.rs `call_body`) | None | P2 | M |
| Pop-out | Own window, follows Webb's current session (W:PopoutViews.cs:70-88) | **Missing** | Multi-window | P2 | L |

### 3.4 Unread count (`WebbUnreadController`, W:Core/WebbUnread.cs)

```
GET  /api/webb/unread                 → {session, count, upTo} or null (also `unread` in /api/webb)
POST /api/webb/read {session, upTo}   → same shape; sends settings {key:"webb-read"} to every client
```

- The server counts Webb's completed replies with text and `message_user`/`ask_user` calls after a read marker kept on
  the server, so every device agrees (docs/webb.md).
- Refresh on `hello`, `opened`, `resync`, `machine`, `settings` with `key == "webb-read"`, `session` for Webb's session.
  With no Webb session, an unrelated `session` event looks again at most every 30 s.
- Requests run one at a time. A request overtaken by a newer one is discarded. A read submits only the captured `upTo`,
  never a guessed latest. If a read's answer has a larger `upTo`, load again before reading.
- **Reading requires all of:** window active, window visible, not minimized, section is `webb`, this document is the
  current one, its task is ready, and its session matches (W:Core/WebbUnread.cs:11-16). Notes, Scouts, and a retained hidden
  document read nothing. The displayed count is 0 while a qualifying chat reads (W:Core/WebbUnread.cs:36).
- A failed load keeps the last count and retries on the next event or activation.

Oscar has `Event::WindowFocus`, and nothing that says a window is minimized or fully covered, so having the focus stands for
active, visible and not minimized.

| Feature | Dross | Needs | Pri | Size |
|---|---|---|---|---|
| Badge | **Present**: the count on Webb's row in the sidebar, 0 while a chat reads (D:webb_rules.rs `UnreadCount`) |  | P0 | S |
| Reading rule | **Present**: the Webb section, its chat on show and loaded, its session the one counted, and the window focused |  | P0 | S |

### 3.5 Notes (W:WebbListViews.cs)

| Feature | Windows behavior | Dross | Needs | Pri | Size |
|---|---|---|---|---|---|
| List | `GET /api/notes` `{notes:[{path,version,updatedAt,updatedBy}]}`; `note` event refreshes; row path, author ("You", "Webb", else the name), time (W:WebbListViews.cs:65-66, 111-131) | **Present** (D:window/notes.rs): a `note` event asks for the list, and the note open is read again if its version has moved |  | P1 | S |
| Filter | Local, path contains, case-insensitive; Esc clears; per section (W:Core/WebbListRules.cs:11, WebbListViews.cs:32-47) | **Present**: its own field beside New note, kept while away |  | P1 | S |
| Empty | "No notes yet.", "No notes match." | **Present** |  | S |
| Read | `GET /api/notes?path=` `{note:{…,content}}`; author and time, Markdown, Edit (W:WebbListViews.cs:132-162) | **Present**: as much as the server keeps, 100,000 bytes. Links work, and Page Up and Page Down move it |  | P1 | S |
| Edit | Multi-line editor; Save `POST /api/notes {path,content,version}`; Cancel; a save error keeps the draft; list row updates (W:WebbListViews.cs:163-200) | **Present** |  | P1 | M |
| Drafts | One per path, survives navigation and restart; a live version change doesn't replace a draft (W:Core/WebbListRules.cs:23-55, ProfileDrafts.cs) | **Present**: on the disk with the version they began from, up to 60,000 bytes. Longer, only while this runs, as part of a note saved over it would lose the rest |  | P1 | S |
| New note | `+` button; dialog "Note path"; `POST /api/notes {path,content:"",version:0}` (W:TaskViews.cs:582-595) | **Present**: a New note button and a `Dialog`. No path keeps it open. Ctrl+N is with the keys (2.12) |  | P1 | S |
| Delete | Server has `{path,delete:true}`; Windows doesn't offer it (srv:webb.rs:825-831) | **N/A** for parity | | | |
| Routes | `#/webb/notes/<path>`, each segment encoded | **Present**: and a note that has gone says so and is forgotten |  | P1 | S |

### 3.6 Scouts (W:WebbListViews.cs:67-110)

Scouts are Webb's child residents. `/api/webb` lists them as
`{id,name,title,machineName,machineDisplayName,state,live,lastActivityAt,paused,everyMinutes,nextRunAt}`, where `id` is the
Scout's latest session (srv:webb.rs:126-152).

| Feature | Windows behavior | Dross | Needs | Pri | Size |
|---|---|---|---|---|---|
| List | `scouts` from `/api/webb`, then `GET /api/sessions/{id}` for each, at most 8 at once; a failure leaves that Scout without a task; a live event for one updates it in place; a new agent session triggers a reload (W:WebbListViews.cs:81-110, MainWindow.xaml.cs:378-389) | **Present** (D:window/scouts.rs): one at a time, as all requests are, and only while Scouts is on show |  | P1 | M |
| Row | `#N title`; dot; chips as a task row; supplement `cwd · every 30 min` or `every 2 h`; status "Paused" when paused, else task status, else raw state (W:WebbListViews.cs:67-80, Core/WebbListRules.cs:9-10) | **Present**: chips are colored words on the detail line, as in the task list |  | P1 | S |
| Filter | Name or title contains, or `#N`; local (W:Core/WebbListRules.cs:12-18) | **Present** |  | S |
| Empty | "Webb isn't set up on this server.", "No Scouts yet.", "No Scouts match." | **Present** |  | S |
| Open | The Scout's task in the normal task view; route by name `#/webb/scouts/<name>`; "No Scout X." when gone (W:TaskViews.cs:363-376) | **Present** |  | P1 | S |
| Stale selection | Selected Scout gone: forget and say so (W:WebbListViews.cs:108-109) | **Present** |  | S |
| New | Ctrl+N does nothing on Scouts; no `+` (W:MainWindow.xaml.cs:196, 503) | n/a | | | |

Pausing, resuming and creating Scouts are Webb's tools. No Windows view offers them.

## 4. Settings

Windows has one settings section: a list of nine pages and two commands on the left, the page on the right
(W:SettingsViews.cs:46-77, Core/Settings.cs:7-18). At a width of 700 or more it opens on Machines; narrower it opens on the list. It keeps the
page, per-page scroll and unsaved edits while you move around, and clears everything on an account change
(docs/windows-settings-parity.md:59-68). Esc and Back walk an internal history (W:SettingsViews.cs:139-148).

On Oscar the list is beside the page, in Windows's order, without About (it's in This device) or the two commands. `#/settings` opens Machines at
any width. Each page has its own place to scroll and keeps what's typed while you move around, but for Auth keys and a key on Servers (D:window/settings/).

**Priorities at a glance.** By your definition, none of it is P0: daily task work doesn't depend on it, because these are
server settings other clients can change. The exception is reading the Webb display setting, which section 3 counts
as P0. The page shell, Machines and Webb are the P1s.

| Page | Route | Dross | Pri | Size | Key toolkit needs |
|---|---|---|---|---|---|
| Shell: list, detail, back | `#/settings` | **Present**. Esc only leaves `#/add/<code>`; Alt+Left and Alt+Right are the window's history | P1 | S | T1 |
| Servers | `#/settings/servers` | **Present**, with a pasted key instead of a sign-in | P2 | M | T5, L1, L2 |
| Machines | `#/machines`, `#/add/<code>` | **Present**. Remove: the server has no route for it, nor does any client offer it | P1 | L | T2, T6, T11, T18 |
| Devices | `#/phone` | **Present**. Never sends a time zone | P2 | M | T4, T17 |
| Webb | `#/settings/webb` | **Present**. The Webb section reads it through `Shared::webb_display` | P1 | S | T2 |
| Calls | `#/settings/calls` | **Present**: preferences for the phone | P2 | S | T2, T4 |
| Connect | `#/connect` | **Present** | P2 | M | T2 |
| Auth keys | `#/settings/auth-keys` | **Present** | P2 | M | T5 secret |
| This device | `#/settings/device` | **Present**, small: see 4.8 | P2 | S | T2 |
| About and updates | `#/settings/about` | **Present**: opens This device, with the version | P2 | S | None |
| Sign out, Exit | list rows | **N/A**: see 4.10 | P2 | S | T6 |

### 4.1 Servers (W:SettingsServers.cs, ServerProfiles.cs)

Local only. For each saved server, a card titled with the origin:

- Current: "Selected", and Sign out if signed in.
- Other: Switch.
- Remove if more than one: confirm "Remove this server?" with the address; unregisters the device, logs out, deletes the stored token.
- Then a "Server" field, placeholder `https://server.example`, and Add server.

Validation is HTTPS origin only: "Enter an HTTPS server address." or "Use only the server address: https://…" (W:Platform/ServerOrigin.cs:26-42).
Switching stops services, clears section views and restarts on the new client. Drafts stay on disk, keyed by origin.

**On Oscar:** the boot server is always listed and can't be removed. Others have an address and a pasted key, kept in `.webb3/servers.json` (D:servers.rs). Adding one
goes there, and the program builds the window anew for it (D:bin/oscar-webb3.rs). A pasted key is HTTPS only, and needs the `ca` grant; only the boot server can be HTTP or use `webb3-at`. Remove forgets the key
without `POST /api/logout`, since the same key may be in use elsewhere. A key pasted for the boot server goes in front of the boot key until it's removed.

### 4.2 Machines (W:SettingsPages.cs:37-229)

**Add a machine.** A block of instructions, with commands built from the server's origin and a Copy button on each:

- Claude Code: `claude plugin install webb3 --marketplace <origin>/plugins`, and the `/plugin` steps.
- Codex: `codex plugin marketplace add <origin>/plugins`, `codex plugin add webb3@webb3`, and the `/plugins` and `/hooks` steps.
- Without either: `curl -fsSL <origin>/install.sh | sh`; on Windows a link to `<origin>/downloads/webb3-daemon-windows-x86_64.exe` and
  `webb3-daemon connect <origin>`.
- Claude in bypass permissions mode: `"crossSessionInbound": "accept"` in `~/.claude/settings.json`.

**Machines list.** "Show hidden machines" checkbox (local, not saved). Status line. A four-column table, weights 24/22/32/22:
Machine, Status, Harnesses / capabilities, Actions.

- **Pending requests first**, each a card: "`<name>` wants to be added", `os, arch`, ", replaces the one below"; Don't add; Add. `POST /api/machines/requests/{code} {add}`.
- **Each machine** (hidden ones only when shown; VMs with `vm.state == "deleted"` never):
  - **Machine:** a color dot button, opening a dialog: preset select (blue, green, red, purple, amber, pink, teal, indigo, brown, olive) and a color picker with no alpha. Saves a preset name if the color matches one, else `#rrggbb`. `POST /api/machines/{id}/color {color}`.
  - **Name:** a button; click replaces the row with an inline editor with field placeholder the registered name, Save, Cancel, "Use registered name" (clears the field). Enter saves, Esc cancels. Up to 80 characters; no markup or control characters. `POST /api/machines/{id}/display-name {displayName}`.
  - **Status:** "Connected", "Never connected", "Last seen just now", "Last seen 5m ago".
  - **Capabilities:** `claude 2.1, codex 1.0` or "None reported"; `os · daemon <version>`; for a VM, "Task VM · <state>" and its error.
  - **Actions:** "Hide by default" checkbox. `POST /api/machines/{id}/visibility {defaultHidden}`; on failure, reverts and says "Couldn't save visibility. Try again."
- Refresh machines. Footnote: "Hidden machines' tasks appear when you select the machine or search."
- `machine` event refreshes the page.

**Direct link** `#/add/<code>` (W:SettingsPages.cs:147-165). `GET /api/machines/requests/{code}`. Titles: "Add X?", "X added", "X not added", "This link has expired"
(with "Connect the machine again for a new one."). A 404 says "No machine is asking to be added with this link." A link back to Machines.

**On Oscar:** the Windows download link and `curl` commands are copyable text; nothing here needs a browser. A color
picker isn't justified: preset swatches and a hex field cover the same choices (T18). The list comes before the instructions, so that a machine asking to be added is seen first, and
below 420 pixels a row's cells stack. The server has no route to remove a machine, so Hide by default is as far as it goes.

### 4.3 Devices, route `#/phone` (W:SettingsPages.cs:231-309)

**Devices.** `GET /api/devices` → `{devices:[{id,name,platform,apnsEnv,alerts,calls,createdAt,lastSeenAt,failures,live,permission,appVersion}],sending}` (srv:notify.rs:598-615).

- "Notifications aren't set up on this server." when `!sending`.
- "Sign in to the Webb app on your device to get notifications here." when empty.
- Each: name; `Notifications` or `No notifications`, `· Calls`, `· Last seen …`; Remove (`DELETE /api/devices/{id}`).
- Send a test notification when sending and non-empty: `POST /api/devices/test` → `{sent}`; "No device received it.", "Sent to 1 device.", "Sent to N devices."

**Quiet hours.** `GET /api/settings/notify` → `{quietStart,quietEnd,timezone,delaySeconds,preview}`.

- Text: "No notifications or calls between these times. What arrives meanwhile is sent when they end."
- From and to, 24-hour time pickers, either optional; the time zone shown; Save; Clear (blanks the pickers, doesn't save).
- Save posts only changed fields and sends the device's IANA zone (W:SettingsPages.cs:260-272).
- Unsaved edits survive a refresh. No event notifies a change (docs/windows-settings-parity.md:51-54).

**Notification text.** Show: Task name, Full text, Hidden; `POST /api/settings/notify {preview:"task" or "full" or "hidden"}` immediately.

`delaySeconds` isn't editable, only preserved. Refresh button.

**On Oscar:** this page manages other devices, so it works without Oscar being a notification target. The zone is the catch: Oscar
has no time zone source (L4), so saving must not overwrite `timezone` unless the user chooses one. It shows the server's value and leaves it. From and to are selects of each half hour, plus Off and any other time the server has.
The server needs both or neither, and says so.

### 4.4 Webb (W:SettingsPages.cs:12-35, Core/Settings.cs:29-81)

`GET /api/settings/webb` → `{internal:bool, categories:{tools,thinking,messages,starts,reports,events:bool}}`.
`POST` a partial: `{internal:false}` or `{categories:{reports:false}}`; the reply is the whole value.

- Master: "Show Webb's internal actions" / "Messages, questions, approvals and errors always show."
- Under it, indented, one checkbox each, in this order, with these details:

| Id | Label | Detail |
|---|---|---|
| `tools` | Tool calls | Reading tasks, To-dos, notes and the board; writing To-dos, notes and wake-ups |
| `thinking` | Thinking | Webb's reasoning between steps |
| `messages` | Messages with tasks | Messages Webb sends to tasks, theirs to Webb, and Webb's board posts |
| `starts` | Task starts and stops | Tasks Webb starts or stops, and Scouts it sets up or changes |
| `reports` | Task and Scout reports | Tasks that failed or are waiting on you always show |
| `events` | Check-ins and wake-ups | Check-ins, wake-ups, nightly reviews and To-dos falling due |

Rules, easy to get wrong (docs/windows-settings-parity.md:44-49):

- Nothing is editable until a load succeeds. "Loading…"; on failure, the error and Try again. Never write defaults after a failed load.
- Master off disables and visually unchecks the categories, but their stored values are kept: `Shows(id) = internal && categories[id] != false`.
- A write patches one field. While a write runs, controls are disabled. An invalidation during a write reloads afterwards.
- A failed write restores the confirmed state.
- The `settings` event with `key:"webb-display"` reloads.

### 4.5 Calls (W:SettingsCalls.cs, Core/CallPreferences.cs)

`GET` and `POST /api/settings/calls` → `{answerer,model,effort,fastMode,calls,unavailable,efforts,lastError:{at,message}}`; `POST` a patch.

- Who answers: Webb, Fast assistant. Saved on change.
- Availability line: "Calls aren't set up on this server." and `unavailable` when `fast`.
- Fast assistant block, enabled only when `answerer == "fast"`:
  - Model field, Save model (no save if blank or unchanged).
  - Reasoning select from `efforts`.
  - Fast mode toggle, "Priority processing, at twice the token price."
- "Changes apply from the next call." `lastError.message`. Refresh.

**On Oscar:** calls can't be made here, but this setting decides how calls behave on the user's phone. The page says so, and works without audio.

### 4.6 Connect (W:SettingsPages.cs:311-375)

`GET /api/mcp` → `{mcpUrl,public,instructions,grants:[{id,name,scope,kind,createdAt,lastUsedAt}]}`.

- "Connect an assistant": `mcpUrl` with Copy. When `!public`: "ChatGPT and Claude need a public URL: set mcp.public_url in the server config."
- ChatGPT: four numbered steps; Copy instructions copies `instructions`.
- Claude: three numbered steps.
- Claude Code, Codex and pi: text, link to Machines, `webb3-daemon install-plugins` with Copy.
- Other clients: "Transport: Streamable HTTP. Authentication: OAuth, or a token from below sent as Authorization: Bearer <token>."
- Tokens: Name field, "Read only" checkbox, New token (needs a name). `POST /api/mcp/tokens {name,readOnly}` → `{id,token}`. Token appears once with Copy and "Shown once." Kept only in that view's memory, cleared with it.
- Connected: "Nothing yet.", or each grant: name; `App` or `Token`; `Read and control` (scope contains `control`) or `Read only`; "Not used yet", "Used just now", "Used 5m ago"; Revoke (`POST /api/mcp/grants/{id}/revoke`).
- Refresh. No event; refreshes after its own actions.

### 4.7 Auth keys (W:SettingsAuthKeys.cs, Core/AuthKeys.cs)

For launching tasks on exe.dev. Top line: "Used when launching tasks on exe.dev."

`GET /api/settings/auth-keys` → `{ownerId,storageAvailable,codex,claude,github?}`, each `{configured,expiresAt?,fallbackAvailable}`.
`POST /api/settings/auth-keys/{provider} {credential}` and `DELETE` the same path, both with header `X-Webb3-Auth-Owner: <ownerId>`, and `Cache-Control: no-store`.
HTTPS required, except a literal loopback host (W:Core/AuthKeys.cs:15-18).

Three provider cards:

| Provider | Title | Instructions |
|---|---|---|
| `codex` | Codex | Run codex login, then paste the full ~/.codex/auth.json file from your ChatGPT sign-in. The saved access token expires; replace it when needed. Device codes and API keys aren't accepted. |
| `claude` | Claude Code | Run claude setup-token and paste its reusable subscription token. One-time sign-in codes and API keys aren't accepted. |
| `github` | GitHub | Enter a personal access token with access only to the repositories you need. |

Each card: status "Saved" or "Not saved", "· Expires …" or "· Expired …", "Server fallback available"; a masked field (max 102,400);
Save, labeled Replace when configured; Cancel (clears the field); Remove.

Rules:

- Pasting into Codex parses JSON and stores it compact, since a masked field is single-line. Bad JSON: "Paste the full Codex auth.json file."
- A 428 means the owner changed: clear all input, reload, "Refresh Auth keys and try again."
- Errors are mapped, server text isn't shown: 401 "Sign in again to manage auth keys."; 403 "This account cannot manage auth keys."; 404 and 503 "Auth keys aren't available on this server."; 400 and 413 "Check the credential format and size, then try again."; otherwise "Couldn't update auth keys. Try again."
- `storageAvailable == false`: "Saving auth keys isn't available on this server." Fields disabled.
- **The page is discarded when you leave it**, and fields are cleared (W:SettingsViews.cs:149-154, SettingsAuthKeys.cs:10-16, 110-116). No draft of a credential survives navigation.

**On Oscar:** the masked field refuses copy and keeps no undo history, and the JSON paste uses `paste_to_program` (T5). A plain HTTP server is refused before anything is sent, with its own message. 401 says the device key wasn't accepted, as there's no signing in again here.
Windows shows local time for an expiry; Oscar shows UTC, labeled.

### 4.8 This device (W:SettingsDevice.cs:10-67)

| Block | Option | Oscar |
|---|---|---|
| Account | Server (text), protection note, Sign out | Show server. Sign out **N/A** until key entry exists (L1) |
| Appearance | Use system, Light, Dark | **N/A**: one theme (TOOLKIT.md) |
| Appearance | "High Contrast follows Windows…" | **N/A** |
| Notifications | "Notifications while Webb is running" | **N/A**: no notification service (L5) |
| Notifications | "Keep Webb in the tray when windows close" | **N/A**: no tray |
| Notifications | Link "Quiet hours and phones" | Keep, as a link to Devices |
| Calls | Availability line | **N/A**: no calls here |
| Keyboard | Help text, stale (summary) | Write a correct one for Oscar's keys, or omit |

Most of this page has no meaning on Oscar. **Decision: it's a page**, with the server, the version and the keys that work, because those have nowhere else to go, and it takes About with it. It has nothing to change.
Language isn't on it: it's fixed at the start of the program, by the machine, and only English is translated, so a line would only say what the page's own words show. The keyboard layout is the session's, which a program can't read. The link to Devices is left out, as Devices is in the same list.

### 4.9 About and updates (W:SettingsDevice.cs:69-121)

Version, status, Check for updates, Open App Installer, Windows update settings, signature explanation, Exit Webb. **N/A** apart from a version line
and Exit: `tools/ship.py` updates Oscar. Oscar's client has no version constant today.

### 4.10 Rows outside the pages

- **Sign out** (W:SettingsViews.cs:233-244): refused during a call; confirm "Sign out of webb3 on this device?" "Your drafts will stay on this device. You can sign in again in your browser."; saves drafts first. **N/A** on Oscar (L1).
- **Exit Webb**: quits. **N/A** on Oscar: Windows needs it for the tray, and here the window's close box quits.

### 4.11 Live refresh for settings

`settings`, `opened`, `resync` reload Webb, Calls and Devices. `machine`, `opened`, `resync` reload Machines (W:SettingsViews.cs:171-181).
Settings invalidations never rebuild an editor, so a half-typed field survives.

**On Oscar:** a page reloads when it's opened, and while it's showing. `webb-read` reloads nothing here. A reload doesn't hold the controls, as only a write does, so it can't take the keyboard from a field.

## 5. Task filtering and grouping

The Windows rules live in `W:Rules.cs`, `W:Models.cs:58-67` and `W:TaskHierarchy.cs`. The web has the same logic
(web:SessionList.tsx, util.ts), which is the reference where Windows's copy is unclear. Write these as pure functions on
`Session` so they can be tested without a window, as `W:Webb.Core.Tests/Program.cs:305-338` and `TaskHierarchyChecks.cs` do.

### 5.1 Fields needed on `Session`

Dross's `Session` (D:api.rs:22-37) needs these added:

```
parentId, launchedBy, spawnedByAgent, userAsked, machineId, machineDisplayName, machineColor,
machineDefaultHidden, harness, cwd, state, activity, ext (agent, waitingUntil), headSeq (has it),
createdAt, lastActivityAt, promptedAt, archived (has it), children, pendingPermissions, openAsks,
subagentsRunning, backgroundTasksRunning, tasksRunning, tasksWaiting, replyOwed, replyStopped,
finalItemId (has it), reviewed (has it, but as bool defaulting true), live, relation, control.can.*
```

`reviewed` is three-state: `Unreviewed = reviewed == false`, and a server that omits it is treated as reviewed (W:Models.cs:53-54). D:api.rs:69's default matches.
Keep `lifecycle` too, for a cross-check in tests. It isn't enough alone (5.5).

### 5.2 Derived values (W:Models.cs:60-67)

```
isAgent     = truthy(ext.agent)    // true, non-empty string, non-zero number, object or array
agentMade   = launchedBy != null || (spawnedByAgent && userAsked == false)
needsUser   = pendingPermissions > 0 || openAsks > 0
              || state in {awaitingApproval, awaitingInput}
waitingUntil= state == "running" && ext.waitingUntil is a number ? that : null
isWorking   = (state == "running" && waitingUntil == null)
              || subagentsRunning > 0 || backgroundTasksRunning > 0
waitingOnTasks = tasksRunning + tasksWaiting
isBusy      = isWorking || state in {awaitingApproval, awaitingInput} || waitingOnTasks > 0
order       = promptedAt ?? createdAt ?? lastActivityAt ?? 0
```

An agent's output doesn't move its session: order uses the last prompt, not the last activity.

### 5.3 What's fetched

```
mode      kind param   archived param
Tasks     tasks        false
Agents    agents       false
Archived  tasks        true             // Windows. The web omits kind, so archived agents show too.

GET /api/sessions?kind=&archived=&limit=200
```

The server already narrows this (srv:api.rs:510-580):

- Only `head_seq > 0`.
- `kind=agents`: `ext.agent` present. `kind=tasks` with no `q`: `ext.agent` absent.
- Hidden machines excluded unless `machine`, `q` or `parent` is given, or `kind=agents`.
- Without `parent`: top-level only. Excludes `parent_id` set, children linked by `task_links` to a non-agent parent, and sessions launched by a non-agent.
- With `parent=<id>`: `parent_id = id`, or linked in `task_links`, or `launched_by = id` with no parent and no link.
- Ordered by `coalesce(prompted_at, created_at, last_activity_at) DESC`.

Windows sends only `kind`, `archived` and `limit`. Machine and text filter are local. Two consequences to decide on, section 9:

- Picking a hidden machine in Windows's filter shows only what live events happened to deliver, since the server hides it from the fetch. The web passes `machine` to the server.
- Windows's local text filter only sees 200 rows. The web passes `q`, debounced 200 ms.

**Recommendation: send `machine`, `harness` and `q` to the server as the web does, and still apply `Matches` locally for live rows.**

Live updates: every `session` event on `/api/events?list=1` replaces that session in memory, for every session on the server, whatever it is.
So the local rule must run on each render (W:MainWindow.xaml.cs:392-393). A fetch merges over the current data: anything replaced by an
event while the GET was in flight wins (W:SectionViews.cs:215-225).

### 5.4 `Matches` (W:Rules.cs:39-50)

```
q = foldQuotes(trim(filter.query))

matches(s, f) =
     (s.parentId == null || (s.spawnedByAgent && f.mode != Agents))   // 1 top level, or agent-started
  && s.archived == (f.mode == Archived)                               // 2
  && s.headSeq > 0                                                    // 3 has content
  && (f.machine == "" || s.machineId == f.machine)                    // 4
  && (f.mode == Agents   ? s.isAgent                                  // 5
    : f.mode == Archived ? true
    :                      !s.isAgent || q != "")
  && (f.machine != "" || q != "" || f.mode == Agents
      || !s.machineDefaultHidden)                                     // 6 hidden machines
  && (f.harness == "" || s.harness == f.harness)                      // 7
  && (q == ""                                                         // 8
      || contains_ci(foldQuotes(title + " " + cwd + " " + project), q)
      || taskNumber(q) == s.number)
```

Case-insensitive is `OrdinalIgnoreCase` in C# and `toLowerCase()` on the web. TOOLKIT.md says case changes go through `oscar-intl`, but its public API has no case mapping yet (`intl/src/lib.rs`), so either add it or use a plain Unicode fold in the client.

The text is `Title`, not the display title, so a task with no title doesn't match the word "Untitled" (W:Webb.Core.Tests/Program.cs:335).

`foldQuotes`: `‘` `’` become `'`; `“` `”` become `"`.

`taskNumber(q)` (W:Rules.cs:55-60):

```
digits = trim(q) with all leading '#' removed
if len(trim(q)) - len(digits) > 1 → none     // "##12"
if digits empty or longer than 9 → none      // "#", "1234567890"
if any char isn't ASCII 0-9 → none           // "12a", Arabic digits
parse digits
```

### 5.5 Hierarchy pass, before grouping (W:TaskHierarchy.cs:12-22, 36-51)

**Build the graph.**

```
loaded    = map parent id → children from GET /api/sessions?parent=
nodes     = all sessions from loaded and the list; the list's copy wins for a duplicate id
edges     = (parent, child) for each loaded child
          + (s.parentId ?? s.launchedBy, s.id) for each node with either,
            unless that parent is in loaded          // a loaded parent's answer is authoritative
children  = edges without self-edges, deduplicated, child in nodes and headSeq > 0,
            sorted by createdAt ascending, then id (ordinal)
```

`childCount(s) = s in loaded ? children(s).len : max(s.children, children(s).len)`. A loaded empty answer overrides a stale server count.

`descendant(id, pred)` walks children depth-first with a path guard, so a malformed cycle ends.

**Project each node** before grouping, then give the original sessions back to the groups:

```
orphan = s.parentId != null && s.parentId not in nodes && (s.needsUser || s.id == selected)
s'.parentId           = orphan ? null : s.parentId
s'.pendingPermissions = (s.pendingPermissions > 0 || descendant(s.id, needsUser))
                        ? max(1, s.pendingPermissions) : 0
s'.subagentsRunning   = (s.subagentsRunning > 0 || descendant(s.id, isBusy))
                        ? max(1, s.subagentsRunning) : 0
```

This is why the server's `lifecycle` isn't enough: it doesn't know what the client has loaded. A stale idle parent with a working helper belongs in Working; a parent with a waiting helper belongs in Needs you, and a child waiting with its parent out of the list must still appear.

### 5.6 Grouping (W:Rules.cs:61-80)

Take the matching projected sessions, sorted by `order` descending. The first rule that fits decides:

```
1  f.mode != Agents && s.agentMade && !s.needsUser && !s.replyStopped  → Agent-created
2  s.needsUser                                                         → Needs you
3  s.isBusy                                                            → Working
4  s.replyOwed && s.replyStopped                                       → Stopped
5  s.replyOwed                                                         → Working
6  trim(f.query) == "" && !s.isAgent
     && now - max(s.order, s.lastActivityAt ?? 0) > 7 days             → Older tasks
7  otherwise                                                           → Done
```

An unseen final reply doesn't hold a task back from Done. Its row gets the dot. `now` is milliseconds since 1970; only this rule and row ages need a wall clock (L4).

### 5.7 Rendering the groups (W:TaskViews.cs:15-55)

| Order | Group | Header | Rows |
|---|---|---|---|
| 1 | Needs you | Always, with count, even 0 | Always open |
| 2 | Working | Always, with count | Always open |
| 3 | Stopped | Always, with count | Always open |
| 4 | Done | Always, with count | Always open: a task leaves only when archived |
| 5 | Older tasks | Only if non-empty; disclosure with count | Collapsed by default |
| 6 | Agent-created tasks | Only if non-empty; disclosure with count | Collapsed by default |

- A collapsed group still lists the selected task, and any row whose subtree contains the selected task.
- Disclosure state is per window and in memory, not saved (W:MainWindow.xaml.cs:39).
- **Differences from the web, decide before copying:** the web hides empty groups and labels Done only in Tasks mode; it auto-opens Agent-created while filtering; it shows a dot on a collapsed disclosure that has unread rows; it offers Older as "Show N older" inside Done (web:SessionList.tsx:355-405). Windows's empty "Stopped 0" takes vertical space on a small window.
- **Oscar** hides empty groups (section 9), opens Agent-created while filtering and has the dot, as the web does, with Windows's other choices.

**Names.** Oscar's "Waiting on you" is now "Needs you", which Windows and the web use.

### 5.8 Tree rows under a task (W:TaskHierarchy.cs:52-82)

```
walk(session, parent, depth, trail), with a path set guarding cycles:
  needs = descendant(id, needsUser)
  open  = expanded.has(id)
          || (!collapsed.has(id) && (needs || descendant(id, x => x.id == selected)))
  emit row(session, parent, depth, childCount(session), open, status(session), trail)
  if open:
    list    = children(id) not already on the path
    current(c) = isCurrentChild(c, selected)
                 || descendant(c.id, x => x.isBusy || x.needsUser || x.id == selected)
    for c in list where current(c): walk(c, id, depth + 1, ...)
    past = list where !current(c)
    if past not empty:
      emit "Completed N" disclosure at depth + 1, open = completed.has(id)
      if open: for c in past: walk(c, id, depth + 1, ...)

isCurrentChild(s, selected) = s.isBusy || s.needsUser || s.replyStopped
                              || s.state == "error" || s.id == selected
```

An explicit collapse beats auto-opening, for attention and for the selected path, until an intentional reveal or navigation clears it (test vectors in `TaskHierarchyChecks.cs`).

Row keys: top level `s:<id>`; nested `s:<id>|under:<trail>`, where the trail joins URL-encoded ancestor ids with `/`; "Completed" `past:<location>`. Rows with duplicate keys are dropped (W:SectionViews.cs:152).

A row with `childCount > 0` carries a "Subagents N" disclosure below its metadata, separate from selecting the row. Expanding loads `GET /api/sessions?parent=<id>&limit=200`. Live events update loaded children: a session belongs if `parentId == parent`, or `parentId == null && launchedBy == parent` (W:TaskViews.cs:80, MainWindow.xaml.cs:395-399). Expanded parents reload on each refresh. Rows open because of attention load their children automatically (W:TaskViews.cs:124-138). Opening a task reveals its ancestors (W:TaskViews.cs:95-112).

Indent: 16 px per depth, capped at 8 levels (W:MainWindow.xaml.cs:1158).

**Status text per row** (W:TaskHierarchy.cs:32-35):

```
status(s) = s.needsUser                   → taskStatus(s)
          | descendant(s.id, needsUser)   → "Subagent needs you"
          | s.isBusy                      → taskStatus(s)
          | descendant(s.id, isBusy)      → "Subagents working"
          | otherwise                     → taskStatus(s)
```

`taskStatus` (W:Core/TaskPresentation.cs:11-26), first match wins:

```
pendingPermissions > 0 or awaitingApproval → Needs approval
awaitingInput                              → Waiting for you
error                                      → Error
waitingUntil                               → Waiting until <local clock>
running: activity thinking → Thinking; responding → Responding; waiting → Waiting for task;
         compacting → Compacting; else Working
waitingOnTasks > 0                         → Waiting on N task(s)
backgroundTasksRunning > 0                 → N background task(s)
subagentsRunning > 0                       → N subagent(s) working
isAgent && idle                            → Waiting
otherwise                                  → ""
```

**On Oscar**, a row's dot is its status color if it wants the user, has failed or is working, otherwise the unread color (D:rules.rs `row_mark`). Colors are made readable on the list's paper with `readable_on`.

**Status color** (W:TaskMetadataView.cs:94): needs the user or "Subagent needs you" `#a16207`; error `#b91c1c`; working or "Subagents working" `#15803d`; otherwise `#5b6370`.

**Machine color** (W:Core/TaskPresentation.cs:32-39): `blue #1d4ed8, green #15803d, red #b91c1c, purple #7e22ce, amber #a16207, pink #be185d, teal #0f766e, indigo #4338ca, brown #7c4a1e, olive #4d7c0f`; `#rrggbb` as is; else `#5b6370`. Text and outline are lightened or darkened until contrast against the surface is at least 4.5 (W:TaskMetadataView.cs:57-64). A machine's fresh name and color come from `/api/machines` over the session's copy (W:TaskViews.cs:58-59).

**Unread dot** (W:TaskViews.cs:60-61):

```
unread = !s.isWorking && ((s.lastActivityAt ?? 0) > seen.get(s.id, seenSince) || s.reviewed == false)
```

`seen` and `seenSince` are local, per server. `seenSince` is first-run time, so an install doesn't start with everything unread. Opening a task sets `seen[id] = lastActivityAt` (W:TaskViews.cs:234). Here, so does anything else that happens while it's on show.

### 5.9 Filter behavior

- The open task isn't disturbed: its transcript and composer stay even when the filter excludes its row (W:SectionViews.cs:247-249).
- Changing scope (mode, filter, machine, search) keeps each mode's scroll (W:SectionViews.cs:244-253).
- Ctrl+F focuses and selects the filter. Below 700 wide, the list shows over the open task, which stays selected; Esc clears the text, then a second Esc returns focus (W:MainWindow.xaml.cs:1073-1095).
- Global search, Ctrl+K, is different: it's server search through messages, with results in the Tasks list and a "Search" title (section 2.10).

### 5.10 Test vectors

Ported from `W:Webb.Core.Tests/Program.cs:281-338` and `TaskHierarchyChecks.cs`. `now = 1,000,000,000`. A base session: `state idle, headSeq 10, lastActivityAt now-100`.

**Grouping.**

| Session | Group |
|---|---|
| `tasksRunning: 1` | Working |
| base | Done |
| `state: awaitingInput` | Needs you |
| `launchedBy: "parent"` | Agent-created |
| `openAsks: 1, finalItemId, reviewed: true` | Needs you |
| `state: running, finalItemId, reviewed: true` | Working |
| `reviewed: false, replyOwed: true` | Working |
| `replyOwed: true, replyStopped: true` | Stopped |
| `{state:"unknown", headSeq:557, replyOwed:true, replyStopped:true}` | Stopped, and not working |
| `reviewed: false` | Done (unread dot, not a group) |
| `reviewed: true` | Done |
| `lastActivityAt` and `order` both more than 7 days old, no query | Older tasks |
| Same, with a query | Done |
| `{state:"running", ext:{agent:true, waitingUntil:1234}}` | isAgent, not working |
| `{state:"running", ext:{waitingUntil:false}}` | working: a non-number doesn't count |

**Matching.**

| Case | Result |
|---|---|
| Hidden machine, no filter | Doesn't match |
| Hidden machine, filter matches its title | Matches |
| Hidden machine, its machine selected | Matches |
| Hidden machine, Agents mode, an agent | Matches |
| Agent in Tasks mode, no query | Doesn't match |
| Agent in Tasks mode, query | Matches |
| `headSeq: 0` | Doesn't match |
| `parentId` set, not agent-started | Doesn't match |
| `parentId` set, `spawnedByAgent`, Tasks mode | Matches |
| `parentId` set, `spawnedByAgent`, Agents mode | Doesn't match |
| Curly-quote title, straight-quote query, and the reverse | Matches |
| No title, query "Untitled" | Doesn't match |

**Task numbers.** `"1327"` and `" #1327 "` → 1327. `"#"`, `"##12"`, `"12a"`, `"٣"`, `"1234567890"` → none.

**Hierarchy.** Sessions: `parent`; `active` (child of parent, running, created 200); `past` (child of parent, ended, created 150); `nested` (child of active, awaitingInput); `independent` (child of parent, `spawnedByAgent, userAsked:true`, idle, created 400); `orphan` (parent `missing`, awaitingApproval); `orphan-done` (parent `missing`, ended).

| Check | Result |
|---|---|
| Group with no selection | Needs you = `orphan`, `parent`. Done includes `independent`, excludes `past` and `orphan-done` |
| Children of parent | `past, active, independent`: by `createdAt`, not response order |
| A session with the same title as a parent | Isn't its child |
| `status(parent)` | "Subagent needs you" |
| Rows of parent, nothing expanded | `parent, active, nested`, then "Completed 2", with `nested` at depth 2 |
| Rows with parent and active expanded, Completed open | `parent, active, nested, past, independent` |
| Idle parent with running child, no loaded answer | Working, status "Subagents working" |
| Selected a completed child, no explicit state | That child is listed and the parent is open |
| Child's list copy says ended, cached copy says running | Ended wins; parent leaves Working |
| Loaded empty answer, `children: 99` | Child count 0 |
| Cycle `a → b → a` | Two rows, no hang |
| Explicit collapse of parent, attention or selection below | One row, closed |
| Explicit collapse of parent, a new waiting child arrives | Still closed |
| Collapse `active`, select `nested` | Parent open, `active` closed |
| 600 children, one third running, parent expanded | 202 rows: parent, 200 running, one "Completed" |

**Status.** `awaitingApproval` → "Needs approval"; `awaitingInput` → "Waiting for you"; running with `pendingPermissions:1` → "Needs approval"; `ext.waitingUntil` → "Waiting until <clock>", never a relative future.

## 6. Server endpoints and streams

Windows reaches the server two ways: natively through `W:Core/WebbClient.cs` and `W:Core/AuthKeys.cs`, and through the embedded web page. Oscar has to do both natively. **Via** says which. Routes confirmed in `srv:main.rs:328-439`.

`D:endpoints.rs` now has a request for every row below marked No, except what's N/A here, sign-out and device registration. The **Dross** column says what the window uses so far.

### 6.1 Inventory

| Endpoint | Via | Used for | Dross |
|---|---|---|---|
| `GET /api/auth` | native | Live stream asks whether still signed in after a drop | No |
| `GET /api/sessions` | both | Lists, children | Yes: `archived=false&kind=tasks&limit=200` only (D:net.rs:142) |
| `GET /api/sessions/{id}` | both | Metadata, Scouts, ancestors | No |
| `POST /api/sessions` | native | Start a task | Yes, without options (D:net.rs:186) |
| `POST /api/sessions/{id}/archive` | native | Archive | No |
| `POST /api/sessions/{id}/reviewed` | web | Final reply seen | Yes (D:net.rs:178-180) |
| `GET /api/sessions/{id}/items` | web, prefetch | Transcript | Yes: `tail`, `beforeOrd`, `afterSeq`, `limit`, `kinds` |
| `GET /api/sessions/{id}/commands` | web | Pending sends, settings | Yes, for pending sends |
| `POST /api/sessions/{id}/commands` | both | send, interrupt, configure, unsend | All but configure |
| `GET /api/sessions/{id}/raw` | web | Raw links | No |
| `GET /api/sessions/{id}/export` | web | Export | No |
| `GET /api/commands/{id}` | native | Follow a start or proposal | Yes (D:net.rs:213-216) |
| `POST /api/commands/{id}/retry-claude-auth` | native | Start auth hold | No |
| `GET /api/start-requests/{clientMessageId}` | native | Recover a start | No |
| `GET /api/inbox` | both | Open items; `?session=`; `?state=closed&limit&before` | Yes, open and closed |
| `GET /api/inbox/{id}` | both | One item | Yes |
| `POST /api/inbox/{id}` | native | answer, skip, approve, deny, dismiss, reply | Yes |
| `POST /api/inbox/seen` | both | Seen, read | Yes: what shows, and one read with its revision |
| `POST /api/inbox/{id}/run` | native | Run a proposal | Yes |
| `GET /api/permissions` | both | Pending | Yes |
| `POST /api/permissions/{id}` | both | Answer | Yes |
| `GET /api/actions`, `GET /api/actions/{id}` | native | To-dos | Yes |
| `POST /api/actions`, `POST /api/actions/{id}` | native | Create, change | Yes |
| `POST /api/actions/{id}/run` | native | Run next step | Yes |
| `POST /api/actions/{id}/merge`, `DELETE /api/actions/{id}` | declared | No view calls them | No |
| `GET /api/machines` | both | Machines and catalogs | Yes, keeps name, online, harness names |
| `POST /api/machines/{id}/visibility`, `/color`, `/display-name` | native | Settings | No |
| `GET /api/machines/requests`, `GET` and `POST /api/machines/requests/{code}` | native | Add a machine | No |
| `GET /api/machines/{id}/dirs` | native | Folder browsing | No |
| `GET /api/machines/{id}/folders` | native | Recent folders | Yes |
| `GET /api/vm-hosts` | native | New VM | No |
| `GET /api/webb`, `POST /api/webb/start` | native | Webb | No |
| `GET /api/webb/unread`, `POST /api/webb/read` | native | Webb badge | No |
| `GET` and `POST /api/notes` | native | Notes | No |
| `GET` and `POST /api/board`, `GET /api/board/{id}` | native | Board | No |
| `GET /api/files`, `GET /api/files/{id}`, `GET /api/files/{id}/content` | both | Files | No |
| `POST /api/blobs` | native | Upload | No |
| `GET /api/blobs/{sha}` | both | Pictures, attachments | Yes, up to 16 MiB |
| `GET` and `POST /api/settings/notify` | native | Quiet hours, preview | No |
| `GET` and `POST /api/settings/webb` | both | Webb display | No |
| `GET` and `POST /api/settings/calls` | native | Calls page | No |
| `GET /api/settings/auth-keys`, `POST` and `DELETE /api/settings/auth-keys/{provider}` | native | Auth keys | No |
| `GET /api/devices`, `POST /api/devices`, `DELETE /api/devices/{id}`, `POST /api/devices/test` | native | Devices, registration | No |
| `PUT /api/presence` | both | Presence | No |
| `POST /api/notifications/displayed` | native | Alert shown | No |
| `GET /api/mcp`, `POST /api/mcp/tokens`, `POST /api/mcp/grants/{id}/revoke` | native | Connect | No |
| `GET /api/search` | native | Search | No |
| `POST /api/logout` | native | Sign out | No |
| `GET /auth/app`, `POST /auth/app/token` | native | Browser sign-in | No: N/A (L1) |
| `POST /api/calls`, `GET /api/calls/{id}`, `POST .../connected`, `POST .../end` | web | Calls | `GET /api/calls/{id}` could serve call cards. Others N/A |
| `GET /viewer/*` | web | File preview frame | N/A |
| `GET /api/events?list=1&device=&conn=` | native | List stream | Yes, without device and conn; ignores most events |
| `GET /api/events?sessions=<id>` | web | Task stream | Yes; ignores most events |

Routes neither Windows nor `web/src` calls: `POST /api/commands/{id}/recover-delivery`, `POST /api/inbox/{id}/reconcile-delivery`. `GET /api/apps` serves only the web's Apps page. `GET /api/downloads` wasn't traced to a client.

### 6.2 Streams

Both are SSE. `hello` opens each, carrying `retry`. A 20 s keep-alive runs (srv:api.rs:1157). `resync` means the server dropped events: reload (srv:api.rs:1146-1152).

**List stream**, `GET /api/events?list=1` (srv:api.rs:1167-1240):

| Event | Data | Windows does | Dross |
|---|---|---|---|
| `hello` | `{}` | Windows renames it `opened`: full reload, presence, device | Refresh |
| `resync` | `{}` | Full reload | Refresh |
| `session` | The session row, for **any** session | Replace in memory; batch render | Inserts unfiltered |
| `machine` | `{id}` | Refresh; new-task machine list; Machines page | Refresh |
| `inbox` | `{id,sessionId}` | Snapshot refresh | Refresh |
| `permission` | The request | Snapshot refresh | Refresh |
| `action` | `{id}` | To-dos | Ignored |
| `note` | `{path}` | Notes | Ignored |
| `post` | `{id}` | Board | Ignored |
| `file` | `{}` | Files, when showing | Ignored |
| `settings` | `{key}`, including `webb-display`, `webb-read` | Webb display, unread, settings pages | Ignored |
| `command` | The command | Follows a start, proposal runner | Not on this stream without a watch (see below) |
| `notify` | `{key,category,title,body,route,urgent,session?,keys?}` | Toast. Only with `device=` | N/A (L5) |
| `withdraw` | `{keys}` | Remove toasts | N/A |
| `notifications` | `{active}` | Reconcile toasts | N/A |

By the server's code, `command` isn't sent to a stream that isn't watching that session (srv:api.rs:1234-1236), so Windows's `command` handler on the list stream (W:NewTaskViews.cs:580-588) looks unreachable, and its poll does the work. Don't depend on `command` on the list stream.

**Task stream**, `GET /api/events?sessions=<id>`. Comma-separated ids are allowed:

| Event | Data | Web does | Dross |
|---|---|---|---|
| `hello` | `{}`, then `streams` | Catch up | Catch up |
| `item` | The item with `seq`, `ord` | Merge | Yes |
| `session` | The session row | Replace header, composer | Yes |
| `delta` | `{session,stream,turnId?,kind:"text" or "reasoning" or "output",text,off?}` | Append by offset | Yes |
| `streams` | `{streams:[Delta]}` | Replace from snapshot | Yes |
| `streamsEnded` | `{streams:[id]}` | Retire | Yes |
| `command` | The command | Pending sends | Yes |
| `permission` | The request | Approvals | From the list stream, which has it too |
| `inbox` | `{id,sessionId}` | Inline cards | From the list stream, which has it too |
| `settings` | `{key}` | Reload Webb display unless `webb-read` | From the list stream, which has it too |
| `reset` | `{session}` | Reload | Yes |
| `resync` | `{}` | Catch up, reload inbox | Yes |

Each `Ignored` here and in the list stream's table that means something to this client is now `News` from `D:net.rs`, for its section to use: `action`, `note`, `post`, `file`, `settings`, and the task stream's `session`, `delta`, `streams`, `streamsEnded` and `command`. The task stream's `permission`, `inbox` and `settings` aren't, as the list stream carries them too.

Delta rules (web:streams.ts): `off` is where `text` starts in UTF-16 units. Repeats change nothing; overlaps add only what's new; text after a gap is dropped; a stream with `off > 0` and no start isn't shown. A stream retires when its persisted item arrives (`item.streamId == stream`, or `item.id == stream`, or for older Claude and pi items, identical text). Ended streams are remembered so late deltas don't resurrect them.

### 6.3 Shapes for what dross doesn't use yet

Field lists are from `W:Core/Models.cs` and confirmed against the server where cited.

**Session row, additions to what dross reads.**
```
harness, machineId, machineDisplayName, machineColor, machineDefaultHidden, spawnedByAgent, userAsked,
launchedBy, launchedByNumber, parentId, parentItemId, relation, projectRoot, cwd, gitBranch, model,
state, activity, control:{via,sendAs,can:{send,steer,queue,interrupt,approve,configure,configureFastMode,sendNow,unsend}},
usage, ext, createdAt, lastActivityAt, promptedAt, children, pendingPermissions, live, subagentsRunning,
backgroundTasksRunning, backgroundTaskDetails, tasksRunning, tasksWaiting, openAsks, replyOwed, replyStopped
```

**Machine, additions.** Dross drops harness versions and catalogs (D:api.rs:370-385).
```
{ id, name, displayName, os, daemonVersion, harnesses:{claude:"2.1",…}, connected, lastSeenAt, color, defaultHidden,
  vm:{state,error,…}|null,
  models:{ <harness>: { models:[{id,name,resolved,efforts:[],defaultEffort,supportsFastMode}],
                        defaultModel, defaultEffort, permissionModes:[{id,name}], defaultPermissionMode, defaultFastMode } } }
```

**Commands.**
```
GET  /api/sessions/{id}/commands → {commands:[Command]}
Command = {id,sessionId,machineId,kind,state,error,clientMessageId,payload,result,resultItemId,sender?,createdAt}
state: queued, sent, accepted, applied, held, failed, expired, canceled

POST /api/sessions/{id}/commands
  {kind:"configure",  payload:{model?,effort?,permissionMode?,fastMode?}, clientMessageId}   // 400 if nothing to change
  {kind:"unsend",     payload:{messageId:<clientMessageId>}, clientMessageId}
  {kind:"interrupt",  payload:{sendNow:<clientMessageId>}, clientMessageId}                  // Send now
  {kind:"send",       payload:{content:[Part],delivery:"auto",pastes?,model?,effort?,permissionMode?,fastMode?}, clientMessageId}
Part = {type:"text",text} | {type:"image",blob,mediaType,name?} | {type:"file",blob,mediaType,name?}
pastes = [{start,end,lineBreaks,name}]   // UTF-16 units in the expanded message; end exclusive
```
Which settings a task runs with: `model`, `ext.effort` or `ext.thinkingLevel`, `ext.fastMode`, and permission from `ext.permissionMode` (`manual` means `default`), or for Codex from `ext.approvalPolicy` and `ext.sandbox`. Then later `configure` commands layer on until the transcript catches up (web:Settings.tsx:177-220).

**Items, full query.**
```
GET /api/sessions/{id}/items?tail&limit&afterSeq&beforeOrd&afterOrd&kinds&item&history
→ {epoch,headSeq,items,hasMore,projecting,presentationHidden,item?:{found}}
```
`limit` or `tail` defaults to 500, clamped 1..5000 (srv:api.rs:644). `item` reaches back to include it plus 20. `history=true` bypasses presentation hiding (srv:api.rs:699).

**Start.**
```
POST /api/sessions
{machineId,harness,cwd,prompt,content?,pastes?,model?,effort?,permissionMode?,fastMode?,clientMessageId,
 vm?:{host,git,terminate}}                                // with vm, machineId and cwd are ignored
GET  /api/start-requests/{clientMessageId} → Command      // recovery, read-only
GET  /api/commands/{id}                    → Command      // sessionId once mapped
POST /api/commands/{id}/retry-claude-auth {useSavedLogin,clientMessageId} → Command
held: result is JSON {claudeAuth:{reason:"signIn"|"savedLogin"|"unavailable",account?}}
```

**Archive.** `POST /api/sessions/{id}/archive {archived}` → the session. Archiving a task on a VM deletes the VM (srv:api.rs:446-451).

**Inbox, additions.**
```
Item = {id,revision,sessionId,kind:"message"|"question"|"approval",text,questions:[Question],urgency,state,
        createdAt,seenAt,closedAt,answeredVia,answer,requiresResponse,notification,callId,callHistory,
        from:{id,number,title,harness,machineName},needs,replies:[string],
        held:{tool,machine,disclosure?:{title,fields:[{label,before,after,changed}]}},
        proposal:{label,prompt,title?,start?},run,handoff:{state,error}}
Question = {id,header?,question,options:[{label,description?,image?}],multiSelect,other,secret,images:[Image]}
Image = {blob,mediaType,alt}
state: open, notified, answered, approved, denied, skipped, dismissed, settled

GET  /api/inbox?state=closed&limit=30&before=<next> → {items,next}
POST /api/inbox/{id} {action:"answer",answers:{<questionId>:[string]},note?} | {action:"skip"} | {action:"approve"}
                     | {action:"deny",note?} | {action:"dismiss",note?} | {action:"reply",text}
POST /api/inbox/{id}/run {prompt,clientMessageId} → {run:{clientMessageId,commandId,kind,state,error,task,at}|null}
```

**Permissions, full.**
```
Permission = {id,sessionId,tool,summary,input,options:[{id,label,kind}],questions:[Question],state,createdAt}
POST /api/permissions/{id} {decision:"allowOnce"|"allowAlways"|"deny",answers,clientMessageId}
```
The Windows button sends `option.kind` as the decision. Use `options`, not fixed labels. Empty `options` means answer in the Claude app, and the server returns 400 (srv:control.rs:902-905).

**To-dos.**
```
GET  /api/actions?status=open → {actions:[TodoItem],projects:[string]}
GET  /api/actions/{id or number} → TodoItem
POST /api/actions {title,nextStep,…}
POST /api/actions/{id} {status:"done",…}
POST /api/actions/{id}/run {prompt,clientMessageId,task:<id> | start:{machineId,harness,cwd,model?,effort?,permissionMode?,fastMode?}} → {run}
TodoItem = {id,number,ref,kind,title,details,project,priority,status,origin,rationale,waitingOn,requestedBy,handoff,dueAt,
            owner,nextStep,tasks,blockedBy,taskInfo:[ActionTask],evidence,history,duplicateOf,createdBy,createdAt,updatedAt,
            proposal:{sendPrompt,startPrompt,tasks:[ActionTask],start,blockedBy,lastRun}}
ActionTask = {id,number,title,state,machine,harness,live,missing,lastActivityAt,decision:{kind,item,text}}
```
Closed statuses: `done`, `dropped`, `duplicate` (W:InboxViews.cs:619).

**Webb.** See section 3.

**Search.** `GET /api/search?q=` → `{hits:[{sessionId,itemId,snippet,title,harness,lastActivityAt,kind,ord}]}`. `\u0001`, `\u0002` mark matches in the snippet; Windows strips them. A number also returns the task with that number (srv:api.rs:864-877).

**Files.**
```
GET /api/files?q&kind&before&limit → {files:[SharedFile],more}
kind: image, video, audio, document, text, archive, other
SharedFile = {id,name,mediaType,kind,bytes,sha256,uploader,machine,sessionId,taskNumber,note,createdAt}
GET /api/files/{id}/content        → bytes
```

**Blobs.** `POST /api/blobs {mediaType,data:<base64>}` → `{blob,mediaType}`. 5 MB for PNG, JPEG, GIF, WebP; 25 MB otherwise (W:Core/WebbClient.cs:317-323). Server body limit 35 MiB (srv:main.rs:358). `GET /api/blobs/{sha}`; add `?name=` for a file name.

**Machines.**
```
POST /api/machines/{id}/visibility {defaultHidden}
POST /api/machines/{id}/color {color}                  // preset name or #rrggbb
POST /api/machines/{id}/display-name {displayName}     // "" or null clears; 80 chars
GET  /api/machines/requests → {requests:[{code,name,os,arch,state,createdAt,expiresAt,replaces}]}
POST /api/machines/requests/{code} {add}
GET  /api/machines/{id}/dirs?path= → {path,dirs:[string]}   // 502 when the machine can't answer
GET  /api/vm-hosts → {hosts:[string]}
```

**Settings.** Sections 4.3 to 4.7.

**Presence.**
```
PUT /api/presence {deviceId?,conn,state:"foreground"|"visible"|"background"|"closing",items:[string],idle?,locked?}
→ {heartbeat:30,ttl:75}
```
`items` are at most 50 keys `inbox:<id>`, `perm:<id>`, only cards truly on screen. Debounce changes to 1 s. Heartbeat while foreground or visible. On background or closing, send once and stop. Without `deviceId` the server files it under the sign-in, as a browser tab (docs/notifications.md:52-85).

**Devices.** `POST /api/devices {id,name,platform,bundle,apnsEnv:"none",live,permission,appVersion}`. `platform` must be `ios`, `mac`, `windows` or `web` (srv:notify.rs:550).

**Notes, board.** Sections 3.5 and `W:Core/WebbClient.cs:291-297`. `POST /api/board {to:[string],subject,body,inReplyTo?,attachments?}`.

## 7. Toolkit and platform requirements

This list decides what gets built, so it says what isn't needed too.

**Does the sidebar need a Tree? No.** It has seven rows and one nested level. **Does the task list need a Tree? No.** Windows flattens it on purpose into one list, with depth on each row (W:TaskHierarchy.cs:5-6). **Does a list need sections, per-row badges and icons? Yes**, as flat row kinds, not nested containers.

### 7.1 Toolkit

| Id | What | Required behavior | Needed by | Urgency | Size |
|---|---|---|---|---|---|
| **T1** | **List v2** (done) | See 7.2. Row kinds, depth, marks, trailing text, badge, colored detail, stable keys, visible rows, context request | Sidebar, Tasks, Inbox, To-dos, Notes, Scouts, Files, Settings list, Machines rows | P0, first | L |
| **T2** | **Checkbox** | Label and optional detail line beneath, both part of the control. Space and click toggle. Disabled. `set_checked` from code raises no event, so model updates can't echo. `Event::Changed`. Semantics role and value. Mixed state not needed | Question options, Settings > Webb, Machines, Connect, New task (Fast mode, Terminate VM) | P0 | S |
| **T3** | **Hide a control** (done) | `Ui::set_visible(id, bool)`: takes no room, no input, keeps its state including text and scroll. `Stack` needs a page per combination, and `remove` loses state. Focus moves off a hidden control (the working tree has this for zero-size nodes) | Send and Stop swap, filters per section, composer lock, New task VM fields, Check start, proposal buttons, sidebar folding | P0 | S |
| **T4** | **Select changes** (done) | `set_options` while running, keeping the choice by value. `option_enabled(i)`, disabled rows in the popup (offline machines; a current value no longer offered). Placeholder when nothing's chosen. Min and max width instead of widest option. Replacing options while its popup is open is deferred or safe. Options with a separate value and label belong in the app | Mode, machine, harness filters, file type, composer pickers, New task, Settings | P0 | S |
| **T5** | **TextArea changes** (done, but for Enter on key repeat, from T15) | **Placeholder**, drawn only when empty. **Secret** variant: one mask per grapheme, no copy or cut, no undo history, clear from code (TOOLKIT.md already specifies this). **Read-only**: selectable, no edits. **Paste hook**: `.paste_to_program()` raises `Event::Pasted(id)` with the text instead of inserting. **`selection()`** returning a byte range. **`replace(range, text)`** as one undo step, with caret control. **Enter suppressed on key repeat**, once `Key` has it (T15). Focus gained and lost events | Filters, composer, New task, secret questions, Auth keys, proposals, paste viewer, large pastes | P0 for placeholder and secret. P1 for the rest | M |
| **T6** | **Dialog** | Modal within the window: title, any controls, default and cancel buttons, Enter and Esc, focus held inside and restored after, scrolls when too tall, sized to content up to the window. Non-blocking: results arrive as events, since the program owns the loop. A window from `open_another` doesn't meet this, since windows don't stay above one another (TOOLKIT.md) | Confirm sign-out and remove server, archive VM warning, New To-do, New note, New post, start chooser, color, paste and attachment viewers, picture enlarge | P1 | M |
| **T7** | **Menus** | `MenuItem` gains `enabled` and `checked`. `List` and `Document` raise `Event::ContextMenu`. A `MenuButton` control ("…") opens a menu under itself. Keyboard invocation once the key exists (T15) | Row menu, detail overflow, task header menu | P1 | S |
| **T8** | **Image control** | `Image` widget for `Arc<Picture>`: scales to fit with aspect kept, never upscales, fixed or max size, alt as semantic name, click raises `Event::Activated`, focusable, placeholder text when absent. Also `Document`: clicking a block's picture reports `Activated::Image(key)`. Today `Picture` isn't a widget, and shows only inside `Document` at up to 320×240 (UI:document.rs `THUMB_*`) | Question pictures, attachment cards, lightbox, file preview, transcript enlarge | P1 | M |
| **T9** | **Document positions** (done) | `section_rect(key)` in document coordinates. `first_visible()` for "what's at the top", with offset, to restore a place. `scroll_to_section(key, center)`, by way of `Scroll::scroll_to`. Enough for the reviewed rule (end in view), jump to item, Find and returning to a task | Reviewed rule, jump, Find, section restore | P0 for `section_rect`, then P1 | S |
| **T10** | **Horizontal Split** | Side-by-side variant of `Split`, which today only stacks (UI:split.rs). Min and max for the first pane, starts at a given width, `Left` and `Right` keys move it, reports its position so the app can save it. Mirrors in RTL | List and detail | P2 | S |
| **T11** | **Row wrap** (done) | `Row::wrap()`: children flow to more lines, gap both ways, reports its height for the width it's given. Windows's `FlowPanel` is the model (W:FlowPanel.cs) | Task metadata, composer settings, New task fields, action buttons, Scouts | P1 | S |
| **T12** | **Link button** (done) | A `Button` styled as a link: underlined accent text, no bevel, same keys | Task link in inbox, Machines link, "Open it". Can wait: a plain button works | P2 | S |
| **T13** | **Autocomplete field** | TextArea with an anchored popup of rows that update as you type. Popup doesn't take focus. Down and Up move, Enter chooses, Esc closes, closes on focus loss. Long lists scroll (working tree adds this to menus) | Folder suggestions | P2: existing list and field work | M |
| **T14** | **ProgressBar** | Determinate and indeterminate, follows reading direction | File download | P2 | S |
| **T15** | **Keys and buttons** | Add F1-F12 and the Menu key to `Key`, and to `Input` (`core/src/protocol.rs`). Add repeat to key events. Report mouse back and forward as input. TOOLKIT.md lists these for OSCR v2. Make `TextArea` not swallow Alt+Left and Alt+Right, since Windows uses them for history | F5, F6, context key, held Enter, Back and Forward | P2, except Alt+arrows P1 | M |
| **T16** | **Tooltips everywhere** (done) | `Widget::tooltip` exists, and only `ToolButton` uses it. Per-row tooltips on `List`; `Label`; `Select` | Full date on age, cwd on project, harness name | P2 | S |
| **T17** | **Time field** | `HH:MM` with optional empty value, 24-hour, validates. Two `Select`s would do | Quiet hours | P2 | S |
| **T18** | **Color swatch** | Button showing a color, and a preset swatch row with a hex field. Not a full picker | Machine color | P2 | S |
| **T19** | **RadioGroup** | Arrow keys move within. Windows fakes it with checkboxes clearing each other (W:InboxViews.cs:441), so it's optional | Single-choice questions | P2 | S |
| **T20** | **Semantics** (done for lists: `Info::items`) | Roles for checkbox, radio, list item, with row-level queries. Today `List` reports one `Role::Menu` with all titles joined, so tests can't address a row (UI:list.rs `semantics`) | Every test written from section 5 | P1 | S |

**Not needed for this client:** Tree, Table (Machines is a row with flex weights), Slider, NumberField, TabBar, RichEditor, Ruler, a generic `Expander` (`Document` rows cover it), Label selection (use `Document` for anything readable).

**Existing and sufficient:** `Document` for transcripts, inbox bodies, notes and file text. `Scroll`, `Stack`, `Frame`, `Column`, `Button`, `Label`. `FileDialog` for attach and save. `set_title`. `Event::WindowFocus`, `Event::Resized`, `Ui::wait` with a deadline for a 30 s clock and debounces. `open_another` and, in the working tree, `AnyWindow::wait`.

### 7.2 List v2 in detail

```rust
pub struct ListRow {
    pub key: String,              // identity: selection and scroll anchor follow it across set_rows
    pub kind: RowKind,
    pub depth: u8,                // indent 16 px a level, capped at 8
    pub mark: Option<Mark>,       // Dot(color) for unread; Icon(Icon, color) for sidebar and harness
    pub title: String,
    pub title_bold: bool,
    pub title_lines: u8,          // 1 truncates; 2 for inbox; 0 wraps freely
    pub trailing: String,         // age, right-aligned, quiet; count on a heading
    pub badge: Option<u32>,       // accent pill; grows with digits; hidden at None
    pub detail: Vec<RichLine>,    // quieter lines with colored spans; wraps to detail_lines
    pub detail_lines: u8,
    pub tooltip: String,
}
pub enum RowKind {
    Item,
    Heading,                      // not selectable; title and count
    Disclosure { open: bool, chevron_only: bool }, // emits RowToggled; chevron_only keeps selection on the rest of the row
    Action,                       // "Show more", "Load more", "Try again": Enter or click runs it, selection stays
    Message,                      // "No items.", "Loading…", not selectable
}
```

Required behavior, each tied to a Windows rule:

- **Events.** `RowChosen`, `RowToggled(id,row)`, `RowActivated`, `ContextMenu{id,row,x,y}`. Choosing an Action row doesn't move selection or scroll (W:FilesViews.cs:115-125). Built so: events carry the row's index, which is right when `Ui::wait` returns the event, even if the rows were replaced after it was raised. Read `List::key_of(row)` then, before changing the rows, and keep the key.
- **Keys.** Up and Down stop at the ends rather than wrap, and skip Heading and Message (W:MainWindow.xaml.cs:884-897). Today's wraps (UI:list.rs `step`). Left and Right close and open a Disclosure (W:ListDisclosure.cs:57-62). Home and End. J and K stay with the app.
- **Selection by key.** `select_key(&str)`. It survives `set_rows` by key. A row filtered out clears the highlight but doesn't change what's open.
- **`set_rows` by key.** Today it searches linearly for each row and compares whole rows (UI:list.rs `set_rows`), quadratic on every live event. Match by key; reshape only changed fields.
- **Scroll.** Keep what's at the top in place across `set_rows`, by key (W:ListScroll.cs). `ensure_visible(key)`. Needs the enclosing `Scroll`, as `hold_position` does for `Document`.
- **Visible rows.** `visible_keys()`, for marking inbox rows seen and for presence: "actual rendered rows", not everything loaded (W:Presence.cs:38-51).
- **Wrapping rows.** Heights vary, so layout depends on width. `List` shapes every row at layout today; with 200 top-level rows and nested children, measure before adding anything cleverer.
- **Chips.** Windows draws outlined chips in the machine's color and a harness mark, flowing to more lines (W:TaskMetadataView.cs). **Start with colored spans on a detail line**, `project · machine · Claude · Thinking`, with color doing the work; a boxed chip is P2. The harness marks are color SVGs on Windows; `Icon` is one color at 16×16, which will do, and a name works when no icon is drawn.
- **Sidebar.** Icon, label, badge, a folding row for Webb with `chevron_only`, Settings pinned at the bottom, which is a second list or a Column below the list. The compact rail is P2.

### 7.3 Platform limits

| Id | Limit | Effect | Options |
|---|---|---|---|
| **L1** | **No browser sign-in** | `/auth/app` needs a browser and `webb3://`. The key is `webb3_session`, delivered at boot as `/root/.oscar/webb3-key` (`oscar/desktop-indite.conf`, `tools/ship.py`). So no sign-in page and no sign-out | The boot key stays. **Done:** Settings > Servers takes a pasted key, stored under L2. A device-code flow would be a server change. Calling `/api/logout` would kill the only key, so Sign out isn't offered |
| **L2** | **Done:** a program can have `files` and `network` | `oscar/apps.conf`'s column can say `files,network`, and webb3 does. It keeps drafts, preferences, the last section and the seen map under `.webb3/SERVER` in its `files` directory (D:store.rs, bin/oscar-webb3.rs) | Downloads and attachments can use `files` too. An older launcher leaves out a line it can't read, so `tools/ship.py --apps` sends a new one along |
| **L3** | **Done:** a body can be read in pieces | `Expect::File` still collects into a `Vec` with a limit; 16 MiB for images, 32 MiB for JSON (D:http.rs). Files go up to 2 GiB (docs/files.md:50), and go through `Expect::Body` and `Exchange::read_body` | The network thread reads a turn at a time and stops reading when the disk falls behind. A thread of its own hashes and writes (D:net.rs `Saving`, files.rs `write_files`) |
| **L4** | **No time zone or date formatting** | `oscar-intl` has plurals and numbers, not dates (`msgc/src/lib.rs:14`, `intl/src/lib.rs`). The wall clock is `%epoch` plus uptime, and is only stored with a `ca` grant (D:bin/oscar-webb3.rs:54) | Age labels work from the clock: "5m", "2h", "3d", as `ago` does. Clock times ("3:04 PM", "Waiting until") need a zone: use UTC labeled as such, a boot value, or take `timezone` from `/api/settings/notify` plus tz data. Decide before writing `When` |
| **L5** | **No notification service** | No toasts | Inbox badge and list carry it. Presence keeps phone alerts working correctly. An in-window strip for `notify` would need a device registration, which needs the server to accept a new platform or `web` |
| **L6** | **Clipboard is UTF-8 text, 1 MiB** | No image or file paste. A paste over 1 MiB isn't available, near Windows's 1,000,000 limit | Attach through `FileDialog` |
| **L7** | **No WebRTC, no browser, no audio path for apps** | No calls. The tree has `user/audiod`, but nothing connects it to this client, and WebRTC doesn't exist here | N/A. Keep transcripts of calls readable |
| **L8** | **No browser engine** | External links are copied. No PDF, Office, HTML, video or audio preview. Transcript is native | Text, Markdown and PNG/JPEG preview natively, and others download (D:window/files.rs). HTML shows as its source |
| **L9** | **Image formats** | `oscar-image` decodes PNG and JPEG only (`image/src/lib.rs`, D:image.rs:11-13). Agents and question pictures may be GIF or WebP | Name shows instead, as now. Add decoders if they turn up often |
| **L10** | **One theme** | No dark mode (TOOLKIT.md). Status and machine colors assume a light surface | N/A for parity |
| **L11** | **No drag and drop, no window position API found** | No file drop. Bounds can't be restored, as far as checked | N/A |

## 8. Suggested implementation order

Each step is usable alone. Earlier steps carry no toolkit changes, so they can land while the toolkit moves.

**Step 1: correctness in what exists. No toolkit changes. Mostly S.** Done, apart from what T9 and `TextArea::secret` finish.

- Parse the whole `Session` and `Machine` (5.1, 6.3). This unblocks nearly everything.
- `canSend = resume || control.can.send`.
- Per-task drafts in memory.
- Apply `Matches` to live rows; add the hierarchy and group functions with section 5's vectors as tests. Rename to "Needs you".
- `BadgeCount` rule.
- Permissions from `options`, including empty ones; pass real answers.
- "Mark read" means Complete; fix the label.
- Treat 403 apart from a dead key.
- Reviewed rule, as far as possible without T9: require `WindowFocus`. Finish with T9.
- Inbox body in a `Document`, as Markdown.
- Respect `projecting`.

**Step 2: toolkit for the list.** T1, T3, T4, placeholder and secret in T5, T2, T20.

**Step 3: sections and the task list.** Sidebar with Inbox, Webb, Tasks, Files, Settings. Route model. Section state in memory. Full task list: modes, machine filter, filter text, all six groups, the tree, row content, archive. This is the "proper task filtering and grouping" request.

**Step 4: a transcript that feels alive.** Done, as sections 2.3 to 2.5 say. `session`, `delta`, `streams`, `streamsEnded`, `command`, `permission`, `inbox` on the task stream. Activity line. Pending sends. Stop and Send swap. Timestamps, after deciding L4. Thinking, plans, compaction. Inline questions and approvals.

**Step 5: Webb.** Section, the three not-running states, display filter, unread badge and reading rule, route redirect. Then Notes and Scouts. Agent action cards start here, since Webb's thread is mostly those; the rest can be plain until step 10.

**Step 6: the Inbox, complete.** Done. Questions in full including secret and pictures. Needs with replies. Approval disclosure. Proposals. History. To-dos. T6, T8, T11.

**Step 7: L2 and the composer.** Files grant, drafts on disk, preferences and `seen` are done. Model, effort, permission and fast pickers in composer and New task. Attachments. Large pastes with the rest of T5. New task in full: durable start, Check start, auth hold, folder browsing.

**Step 8: finding things.** Done (tests/finding.rs). T9 in full. Search. Find in conversation. Jump to item. Back and forward. Keyboard. T7 row menus and overflow. Scroll restore.

**Step 9: Settings.** Shell, Webb, Machines with `#/add/<code>`. Then Devices, Connect, Calls, Auth keys as use demands. Servers last, after key entry (L1).

**Step 10: the rest.** Presence, the Board and Files with L3 are done. Remaining agent cards, call cards, background tasks. Pop-outs, using `AnyWindow`. Prefetch only if measured necessary.

**Testing.** `tests/window.rs` drives the headless backend, and section 5 is written to port directly. Per this repository's guidelines, keep caching and prefetch only with a measured benefit on the target; those Windows features exist largely because WebView2 starts slowly, which doesn't apply here.

## 9. Not confirmed, and decisions to make

**Decisions.**

1. **Filter on the server or locally?** Windows filters text and machine locally, which misses hidden machines and anything past 200 rows. The web sends them to the server. Recommended: as the web (5.3).
2. **Show empty group headers?** Windows always shows Needs you, Working, Stopped and Done, even at 0. The web hides empties. On an 800×640 window, hiding them reads better. Section 5.7 lists the other differences.
3. **Which time for `When`?** See L4.
4. **Is Settings > This device worth a page on Oscar?** Yes, small. See 4.8.
5. **Windows's copy.** Several strings fail your UI copy rules or mention Windows. This report quotes them as the source's words, not as text to ship.

**Not confirmed.**

- Nothing was run: not Windows, not the web, not Oscar. Visual details come from XAML and CSS.
- Export conversation on Windows: the link shows, but `DownloadStarting` cancels downloads, so it may do nothing.
- Whether an Oscar window learns it's minimized or fully covered: it doesn't (`core/src/protocol.rs` has no such event). The Webb read rule and presence go by focus, so a covered window with the focus says `foreground`, and one on screen without it says `background`.
- A SHA-256 usable from webb3 for checking downloads: `oscar-tls`'s `ring` (vendor/ring) has `ring::digest`, incremental, with CPU-specific assembly and no allocation. webb3 uses it directly, on the writing thread.
- How `~/.config/oscar-webb3/key` is minted: `tools/ship.py` only copies it.
- List performance on the target. On an M3 Ultra, unthrottled, `examples/list_cost.rs` has a refresh of 200 tasks at 0.38 ms, with 600 under one of them 0.98 ms, and with all 600 showing 1.44 ms, with only what shows shaped.
- `docs/ui-coverage/` holds per-change records, such as `1415-windows-sidebar.toml` and `1371-windows-tasks-find.toml`, not a list of surfaces. It was used to check behavior against the docs, and doesn't add features beyond those above. Not all 255 records were read.
- iOS, macOS and Android clients weren't audited. Web pages Windows doesn't use, such as Home, the full Register, and Apps, aren't parity targets here.
- The toolkit was changing during the audit. `UI:` citations name symbols; recheck T3, T4 and menu scrolling against the branch before building them.
