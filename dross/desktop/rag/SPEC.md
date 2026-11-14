# Rag: a newsreader for qoi

Rag is a native Oscar program that reads Reddit through a [qoi](#the-qoi-backend) backend, the way a late-1990s
Usenet reader read news: groups on the left, posts above, the article and its replies below. It is built from the
desktop's own controls and looks like the rest of the OS. There is no web view in it.

This file is the whole specification. Part 1 says what the program is and how it behaves. Part 2 says how to build
it, in what order, and how each step is checked. Where this file and the code it points at disagree about a toolkit
API, the code is right: read the file named before using a control.

Status: specification only. Nothing here is built. The backend fields in [The qoi backend](#the-qoi-backend) are
live on `rd.tdf.sh` since 2026-11-12 (qoi commit `147c677`).

## Part 1. Product

### 1.1 What it's for

One person reading, voting and replying on Reddit from a dross desktop, with the keyboard, for long sessions.
The reader should be able to work through a group's new posts without touching the mouse, never lose their place,
and read comfortably for an hour.

qoi stays the only thing that talks to Reddit and the only holder of the account. Rag talks only to qoi.

### 1.2 What it keeps from newsreaders, and what it changes

Kept, because they are why those programs were fast to read with:

| From Agent, Outlook Express, Netscape Collabra, trn | In Rag |
|---|---|
| Three panes: groups, headers, article | The same three, with draggable bars between them |
| Unread is bold, and the program knows what you've read | Unread posts are bold with a dot; read state is kept on disk |
| Space reads on: page down, then the next unread article | The same, across the thread and then to the next unread post |
| A thread shows when it has new articles | "96 comments, 12 new" on a post read before; new comments are marked in the thread |
| An article starts with its headers | A quiet From / Group / Posted block under the title |
| Replies quote what they answer | Reply puts the selected text in as a `>` quote |
| Catch up | Mark all read |
| Zoom the article pane | `Z` gives the reading pane the whole window |
| A menu bar with every command, and single keys for the common ones | The same |
| A text-only header list | The post list has no thumbnails |

Changed, from what has been learned about reading on screens since:

- **A thread is one page, not one article at a time.** Reddit comments are short. The post and all its comments are
  one scrolling document, indented by depth, with any branch collapsible. Selecting a comment is for acting on it,
  not for seeing it.
- **Line length is limited.** Text in the reading pane is at most 68 times the font size wide (about 70 characters),
  whatever the window's width, and left-aligned at the reading side. Long lines are the main reason wide windows read badly.
- **Room to read.** Proportional text at the theme's size, 16 px of padding around the reading pane's text, a gap
  between comments, and quiet metadata: author, points and age are smaller and in the detail color, so the body is
  what the eye lands on.
- **Titles get two lines.** Reddit titles are longer than Usenet subjects. A post row shows up to two lines of title
  and one line of detail instead of cut-off columns.
- **Indentation stops.** Depth indents up to six levels. Deeper comments stay at the sixth level and say whom they
  answer, so text never becomes a narrow strip.
- **Ages, not dates.** "3 hours ago". Nothing on dross knows the user's time zone yet.
- **Nothing blocks.** The window answers while anything loads. A slow request never freezes a pane, and going
  elsewhere cancels interest in an answer that hasn't come.
- **Places are kept.** Coming back to a group or a thread in the same session shows it where it was left.
- **Commands are discoverable.** Every single-key command is also a menu item that shows its key.

### 1.3 The window

Opens at 960×680, resizable, at least 640×420. Title: the group's name, then the program's (`rust - Rag`).

```text
┌──────────────────────────────────────────────────────────────────────────────┐
│ File  Edit  View  Group  Post  Help                                          │
├──────────────────────────────────────────────────────────────────────────────┤
│ [Get new] [New post] │ [Reply] [▲] [▼] │ [Next unread]                       │
├───────────────┬──────────────────────────────────────────────────────────────┤
│ Front page    │ Sort: [Hot ▾]                                                │
│ All           │──────────────────────────────────────────────────────────────│
│ SUBSCRIBED    │ • Borrow checker error I can't explain with nested      3 h  │
│ askhistorians │   closures                                                   │
│ dross         │   u/ferris · 482 points · 96 comments, 12 new                │
│ rust       ◀  │   Announcing Rust 1.99                                 5 h   │
│ typography    │   u/steve · 1,204 points · 310 comments · blog.rust-lang.org │
│ OTHER         │ • What are you working on this week?                   9 h   │
│ pics          │   u/mod · 55 points · 140 comments                           │
│               │   Load more posts                                            │
│               ├──────────────────────────────────────────────────────────────┤
│               │  Borrow checker error I can't explain with nested closures   │
│               │  ┌────────────────────────────────────────────────────────┐  │
│               │  │ From    u/ferris                                       │  │
│               │  │ Group   rust                                           │  │
│               │  │ Posted  3 hours ago · 482 points · 96 comments         │  │
│               │  └────────────────────────────────────────────────────────┘  │
│               │  I have a closure that captures a reference and …            │
│               │                                                              │
│               │  ▾ u/alice · 120 points · 2 hours ago                        │
│               │    That's two-phase borrows. The inner closure …             │
│               │    ▾ u/ferris  OP · 40 points · 2 hours ago · new            │
│               │      Thank you, that was it.                                 │
│               │  ▸ u/bob · 3 points · 1 hour ago · 4 replies                 │
├───────────────┴──────────────────────────────────────────────────────────────┤
│ rust: 25 posts, 14 unread                                                    │
└──────────────────────────────────────────────────────────────────────────────┘
```

- **Menu bar**: see [1.9](#19-menus-and-keys).
- **Toolbar**: Get new, New post, Reply, Upvote, Downvote, Next unread. Icons with tooltips. It is out of tab order,
  and everything on it is in a menu, as `TOOLKIT.md` requires.
- **Groups pane**: 170 px wide to start, 120 to 320 by its bar.
- **Post list** over **reading pane**: the list starts at 220 px tall. Its bar moves by pointer or keys.
- **Status line**: what's in the list ("rust: 25 posts, 14 unread"), or what is loading, or the last error with what
  to do about it. Nothing else: no connection indicator, no server name, no account badge.
- **Zoom** (`Z`): hides the groups pane and the post list, so the reading pane has the window. `Z` or Escape brings
  them back with the same sizes. `N`, `P` and Space still move between posts while zoomed.
- **Narrow windows**, under 640 px wide (the phone and other small profiles): one pane at a time, in the order
  groups, posts, reading. Opening a group or a post goes forward; Escape, Alt-Left or a Back button in the toolbar
  goes back. Same state and commands as the wide window.
- Bar positions and the window's zoom are remembered between runs.
- In a right-to-left language the whole window mirrors: groups on the right. Content takes its own direction per
  paragraph.

### 1.4 Groups pane

A `List` with these rows, top to bottom:

1. **Front page**: the account's own front page. Shown only when signed in.
2. **All**: `r/all`.
3. Heading **Subscribed**, then the account's subscriptions, sorted by name without regard to case. Absent when
   signed out or there are none.
4. Heading **Other**, then groups opened this session that aren't subscribed, in the order opened, and users'
   post listings (`u/name`). Absent when empty. A row leaves when the user closes it (context menu, Close) or the
   program ends.

Names show as Reddit has them, without `r/`. A group with unread posts in what has been loaded this session is
bold, with the count trailing it. A group that hasn't been loaded this session shows no count: Rag never fetches
a group the user hasn't opened, so it doesn't know.

Selecting a row with the pointer or Enter opens the group in the post list. Moving the selection with arrow keys
alone doesn't, so that arrowing past ten groups doesn't make ten requests.

At start, Rag opens the group that was open when it last closed, else Front page when signed in, else All.

Context menu on a group: Open, Get new posts, Mark all read, Subscribe or Unsubscribe, Close (Other only).

### 1.5 Post list

Above the list, one row: **Sort** (`Select`: Hot, New, Top, Rising), and when Top is chosen a second `Select`
(Past hour, Today, This week, This month, This year, All time). The choice is remembered per group. Front page
also offers Best and starts there.

Each post is one `List` row:

- **Title**, up to two lines, bold while unread. An unread post has a dot before it; a read one has the room of a dot.
- **Trailing**: its age, short form ("3 h", "2 d").
- **Detail line**: `u/author · N points · N comments`, then where they apply:
  - `, N new` after the comments, in the accent color, when the post was read before and has more comments now;
  - the group, as `· rust`, in listings that mix groups (Front page, All, a `+` group, search over all, a user);
  - the link's domain, as `· blog.rust-lang.org`, for link posts;
  - `· Pinned` for stickied posts, `· NSFW` in red for posts marked over 18,
    `· Picture`, `· Gallery`, `· Video` for those kinds.
- **Tooltip**: the whole title, when it was cut.

The last row is an action, **Load more posts**, when the listing has more. It fetches the next 25 and adds them in
place; the selection and scroll position stay.

Arrow keys move the selection without loading. Enter, a click, `N`, `P`, Shift-`N` and Space open a post in the
reading pane. Opening a post marks it read.

**Get new posts** (`F5`, Super-`R`) loads the first page again. Posts that weren't there before are added at the top
as unread; posts already loaded keep their place and read state, with their points and comment counts updated.
If the selected post is still in the list it stays selected and the reading pane is untouched.

**Hide read posts** (View menu, checkmark) shows only unread posts and the one that's open. Remembered.

An empty listing shows a message row: "No posts." With Hide read posts on: "No unread posts."

### 1.6 Reading pane

A `Document`, at most 68 em wide, with 16 px of padding. Nothing is selected in the list: a message in the middle,
"Select a post to read it." While a thread loads, the post's own part shows at once from what the listing already
had, with "Loading comments…" under it.

Top to bottom:

1. **Title**, 18 px bold. Wraps.
2. **Header block**, on the panel color, in detail-size text, labels in the detail color:
   `From` u/author (a link to that user's posts), `Group` name (a link to the group),
   `Posted` age · points · comments, and for a link post `Link` the address, cut in the middle if long (a link).
   When the post is pinned, or by a moderator or admin, `Posted` ends with `· Pinned`, `· Moderator` or `· Admin`.
3. **Body**: the self-text, from Markdown. See [1.7](#17-text-and-pictures).
4. **Media**, for picture, gallery, video and embed posts. See [1.7](#17-text-and-pictures).
5. A rule, then **Comments** as a heading with the sort: `Comments, sorted by` and a link naming the sort (Best,
   Top, New, Old, Controversial, Q&A) that opens a menu of the others. Changing it reloads the comments.
6. The **comments**, or "No comments yet."

**A comment** is:

- An author line, also the row that collapses it: a chevron, `u/author` in bold, then tags, then in the detail
  color `· N points · age`. Tags: `OP` in the accent color for the post's author, `Moderator`, `Admin`, `Pinned`,
  and `new` in the accent color when the comment is newer than the last time this thread was read.
- Its body, from Markdown, under the author line.
- Its replies, indented one level more.

Indent is one level (18 px) per depth, up to six. A comment deeper than six stays at six, and its author line
starts with `to u/parent ·`.

**Collapsing**: activating an author line (click, or `C` on the current comment) hides the comment's body and all
its replies, and the line then ends with `· N replies` if it has any. Collapsed state is kept for the session.
Comments Reddit scored below zero or that are deleted (`[deleted]`) start open like any other; Rag has no opinion.

**More comments**: where Reddit holds replies back, a row says **Load N more replies** (or **Load more comments**
at the top level). It fetches them and puts them in place. One click, one request. While it loads the row says
"Loading…"; if it fails the row says "Couldn't load. Try again." and can be used again.

**The current comment** is the one commands act on. `J` and `K` move it to the next and previous visible comment,
scrolling it into view with some room above; clicking in a comment makes it current. Its author line has the
selection color behind it. With none current, commands act on the post. Opening a thread starts with none.

**Reading on**: Space scrolls down by a page less two lines. At the bottom, Space opens the next unread post in
the list, loading more posts if that is the last row and there are more. With none left, the status line says
"No more unread posts." and nothing else happens. Shift-Space and `B` scroll up a page.

**Selection and copying**: text selects across blocks, and Super-C copies it, as in any `Document`.

A thread opened earlier this session comes back from memory at the place it was left, and is refreshed only by
Get new comments (`F5` with the reading pane focused, or Post menu). Rag doesn't reload threads by itself.

### 1.7 Text and pictures

**Markdown** is laid out natively: paragraphs, headings, lists, quotes, code blocks, rules, tables, emphasis,
strikethrough, inline code and links. Reddit's own additions:

| Written | Shown |
|---|---|
| `r/name`, `/r/name`, `u/name`, `/u/name` in plain text | Links that open the group or user in Rag |
| `^word`, `^(several words)` | The words, without the caret. There is no superscript |
| `>!hidden!<` | `Spoiler` as a link; activating it shows the words in its place |
| Raw HTML | Shown as text |

**Links.** A link to Reddit that Rag can show (a group, a user, a post, a comment) opens in Rag. A post link opens
the post's group in Other and the thread in the reading pane. Any other link opens a small dialog titled **Link**
with the whole address as selectable text and two buttons: **Copy** and **Close**. dross has no browser to send it
to yet; see [1.12](#112-later). The dialog shows the address, never the link's words, so a link can't lie about
where it leads.

**Pictures.** For a picture post, the still qoi offers (at most 960 px across) shows in the body, scaled to fit
the text width and at most 480 px tall, never enlarged. Clicking it, or Enter on it, opens it in a **picture
window**: a child window showing the same picture as large as fits, Escape to close. A gallery shows its first
picture with `1 of 8` under it; in the picture window Left and Right, or Previous and Next buttons, step through,
each loaded when shown. While a picture loads its place shows "Loading picture…" at the picture's final size, so
the text below doesn't jump. A picture that can't be shown (too big, a format the decoder doesn't read, a failed
fetch) shows a line with the reason and a `Link` to it. Animated pictures show their still.

**Video and embeds** show the still with a line under it, `Video` or the provider's name, and a link to the post's
address, which opens the Link dialog. Rag plays nothing.

**NSFW.** For a post marked over 18, no picture is fetched or shown until the user activates a row in its place,
**Show picture**. That choice holds for that post for the session.

Pictures are fetched only for the post open in the reading pane, never for rows in the list.

### 1.8 Writing

Needs an account selected in qoi. Signed out, the commands are disabled.

**Voting.** `U` upvotes and `D` downvotes the current comment, or the post if none is current. The same key again
takes the vote back. The points change at once and the points text takes the accent color for an upvote and red for a
downvote. If the server refuses, the vote goes back as it was and the status line says why.
Votes aren't retried.

**Reply** (`R`) opens a **reply window**, a child window, not modal, 560×360:

- Title: `Reply to u/alice`.
- A multi-line `TextArea`, focused. If text was selected in the thread when Reply was used, it starts as that text
  quoted with `> ` on each line and a blank line after.
- Under it, in detail text: "Markdown works here."
- Buttons, in reading order: **Cancel**, **Send**. Super-Enter sends. Send is disabled while the text is empty or
  sending.
- While sending: Send says "Sending…" and the text is read-only. On success the window closes, and the new comment
  appears in the thread under its parent, current and scrolled into view. On failure the window stays with the
  text as it was and an error line above the buttons, with Reddit's own reason when it gave one. A send is never
  repeated without the user pressing Send again.
- Closing with text in it keeps the text as a draft for that parent; Reply on the same parent opens with it.
  Sending or emptying the text removes the draft.

Several reply windows can be open at once, one per parent.

**New post** (Super-`N`) opens a window, 600×460: **Group** (a field, starting as the open group; disabled choices
like Front page start empty), **Title**, a `RadioGroup` **Text** or **Link**, then a `TextArea` for the text or a
field for the address, a checkbox **Mark as NSFW**, and **Cancel** and **Post**. Same sending, failure and draft
behavior as Reply. On success the group is opened, sorted by New, with the new post open.

**Subscribe** and **Unsubscribe** (Group menu) act on the open group and move it between Subscribed and Other at
once. A `+` group and Front page, All and users can't be subscribed to, and the command is disabled.

Rag doesn't edit or delete.

### 1.9 Menus and keys

Single keys work when a list or the reading pane has focus, not in a text field. On a keyboard layout that isn't
Latin they are the letters on the same physical keys.

| Menu | Item | Key |
|---|---|---|
| File | Account ▸ (one line per saved account, the selected one marked; disabled line "Not signed in" if none) | |
| | Server… | |
| | Close | Super-W |
| Edit | Copy | Super-C |
| | Select All | Super-A |
| | Find in Thread… | Super-F |
| View | Zoom Reading Pane | Z |
| | Hide Read Posts | H |
| | Collapse or Expand Comment | C |
| | Collapse All Replies | Shift-C |
| | Next Comment / Previous Comment | J / K |
| | Next Post / Previous Post | N / P |
| | Next Unread Post | Shift-N |
| | Read On | Space |
| Group | Go to Group… | G |
| | Get New Posts | F5, Super-R |
| | Search… | / |
| | Mark All Read | Shift-M |
| | Subscribe / Unsubscribe | |
| Post | New Post… | Super-N |
| | Reply… | R |
| | Upvote / Downvote | U / D |
| | Mark Read / Mark Unread | M |
| | Get New Comments | |
| | Copy Link | |
| Help | Keys | F1 |

Tab and Shift-Tab move among the groups pane, the sort row, the post list and the reading pane. Escape, in order:
closes a search, leaves zoom, goes back a pane in a narrow window. Alt-Left and Alt-Right go back and forward
through the places visited this session (group, search, thread), like a browser.

**Go to Group…** is a dialog with one field and **Cancel** / **Go**. It takes `rust`, `r/rust`, `rust+golang`,
`u/name`, and a pasted Reddit address of a group, user or post. A name Reddit doesn't have shows "No such group."
in the dialog, which stays open.

**Find in Thread…** shows a field above the reading pane. Enter goes to the next match, Shift-Enter the previous,
Escape closes it. Matching ignores case. Collapsed comments containing a match are opened.

**Mark All Read** marks every loaded post of the group read. No confirmation: Mark Unread undoes one, and the
posts aren't gone.

**Keys** (Help) opens a child window listing the single keys, built from the same table the menus use.

### 1.10 Search

`/` shows a row above the post list: a field, a scope `Select` (**This group** / **All groups**; only All from
Front page and All), a sort `Select` (Relevance, Hot, New, Top, Most comments), and a close button. Enter
searches. Results replace the post list, with the status line saying `Search "borrow": 25 posts`. They behave as
posts do: opening, read state, Load more. Escape or the close button brings back the group's list at its place.

### 1.11 Accounts, the server, and what goes wrong

**Accounts.** qoi holds the Reddit sign-ins. File ▸ Account lists them and switches between them. Switching
reloads the groups pane and the open group. Rag can't add or remove an account: with none, the Account submenu's
one line is "Not signed in", and Help ▸ Keys' window ends with one sentence: "To sign in, open qoi in a browser."

**Server.** Where qoi is comes from the launcher (the `rag` value). File ▸ Server… is a dialog with one field,
**Address** (for example `rd.tdf.sh`), **Cancel** and **Connect**. Connect checks the address answers before
closing. The address is saved in Rag's files. With no address from either place, the dialog opens at start.

**Read state and settings** are kept in the program's files directory (see [2.6](#26-files)). Without one, they
last for the session.

**What goes wrong**, and what the user sees. The status line holds the last error until the next action succeeds.
An error in loading a pane also shows in that pane, in place of its content, with a **Try again** button.

| Situation | Words |
|---|---|
| Can't connect, or the connection drops | Can't reach the server. Try again. |
| The server's certificate isn't trusted, or there's no clock to check it | The server's certificate couldn't be checked. |
| Reddit is rate limiting (`rate_limited`) | Reddit is busy. Try again in N seconds. (or "in a minute" without a number) |
| Reddit blocked qoi (`blocked`, `challenge`) | Reddit refused this request from the server. |
| Private or quarantined (`forbidden`) | This account can't view this group. |
| No such thing (`not_found`) | Not found on Reddit. |
| The sign-in expired (`reauth_required`) | Sign in again: open qoi in a browser. |
| Reddit failed (`upstream`), or anything unrecognized | Reddit had a problem. Try again. |
| A write refused by Reddit | Reddit didn't accept that. — then Reddit's own reason as written |
| A write while signed out | Sign in to do that. |
| A reply too large to be real, or one that isn't JSON | The server sent something unreadable. |

Try again is always the user's choice. Rag retries nothing by itself, reads or writes, and waits out a
`retry_after` before letting Try again send.

### 1.12 Later

Not in this version, deliberately:

- **Web views.** The browser port (`desktop/browser/`, `desktop/SERVO.md`) isn't runnable yet. When it is, the
  places that need it are: playing video and provider embeds in the reading pane, and the Link dialog gaining
  **Open**. Everything else stays native. `external.rs` ([2.3](#23-crate)) is the one place those go through.
- Signing in from Rag. The inbox and private messages. Editing and deleting. A user's comments (only their posts).
- Kill files and watched threads. Checking every subscribed group for new posts.
- Thumbnails in the post list. Saved-user galleries and the slideshow of qoi's web page.
- Reading without a connection.

### 1.13 Small screens

A phone runs the same program. Nothing asks which device it is on. The window is **compact** when the size it is
given is narrower than 640 units or shorter than 480, and the layout of [1.3](#13-the-window) otherwise; a
`Configure` that crosses either line changes the layout and nothing else — the same model, the same commands, the
same requests, the same places. What the window is given is what it has: the shell's navigation strip and the
keyboard are already taken out of it, and the program subtracts nothing again
([`desktop/TOUCH.md`](../TOUCH.md)). The phone is 360×732 with the keyboard down and 360×472 with it up, and
780×312 in landscape; a window that small is compact by the rule above, without being asked. Landscape is the
same compact layout, not a second arrangement.

**One page at a time**, in this order: Groups, Posts, Thread. Opening a group shows its Posts; a post shows its
Thread. There is no selecting without opening — a single tap does what the click and `Enter` together do on the
desktop, and nothing is asked for on the way that a second tap would undo.

**The top bar** is 44 units high and is drawn the way the OS draws its charcoal title bars, in that style and
never a new one. At its start, **Back** — on every page but Groups. In the middle, the page's own name, cut with
an ellipsis: *Rag* on Groups, the group's name on Posts, and the group's name again on Thread. At its end, a
**menu** button that opens one menu holding the lines of [1.9](#19-menus-and-keys) that the page showing can
actually carry — the table's own order, under the names of the menus they come from, and an unusable line drawn
as unusable, exactly as the menu bar would draw it. There is no menu bar, no toolbar and no status line here:
the top bar and the menu are them.

**The bottom bar** is for the thumb, on Posts and on Thread. Posts: **Get new**, **Search**, **Sort**, **Next
unread**. Thread: **Upvote**, **Downvote**, **Reply**, **Next unread**. Every target is at least 44 by 44 units.
Each one carries the command its menu line carries, from the same table, and is drawn as unusable exactly when
that line is. `Sort` opens the sort menu of [1.3](#13-the-window); nothing in the bar is a command of its own.

**Posts** is the same list as the desktop's, row for row: two lines of title, the detail line under it, unread
bold with the quiet dot of [1.5](#15-the-post-list). A row is at least 56 units tall, so that a thumb lands in
it. **Load more posts** stays the last row.

**Thread** is the same document as [1.6](#16-the-reading-pane), with 12 units of padding and one level of indent
at 10 units, at most four levels deep. Deeper comments stay at the fourth and say whom they answer, which is
what [1.6](#16-the-reading-pane) already does past its sixth. Tapping an author line collapses that comment. A
picture fits the width of the page. Scrolling is the toolkit's own drag — `Scroll` and `Document` already follow
a touch contact on the phone profile, and nothing here invents another way.

**What went wrong** is said where the status line would have said it: one line under the top bar, in the same
words, with **Try again** where that applies, and gone when the next thing works, exactly as [1.11](#111-accounts-the-server-and-what-goes-wrong)
has it. A pane that failed on its own still says so in its own place.

**Nothing opens as a second window here.** Reply, New post, the picture, Search, Go to Group, Server and Link are
pages of this one window, with Back like any other page; on Reply and New post the **Send** or **Post** button
is at the end of the top bar, where a phone puts the thing you press last. Fields say what they are for, with
`InputOptions`: `EnterAction::Search` on search and Go to Group, the `Url` purpose on a link's address,
multiline on a reply. The keyboard is the shell's, and the window is resized while it is up: the field being
typed in stays visible, which the toolkit does by revealing the caret through its scroll ancestors.

**Back**, in order: the page that opened over another closes first; then Thread goes to Posts; then Posts goes to
Groups. Each page comes back where it was scrolled.

**Everything works by tap.** No command, no place and no piece of information may depend on a key, a hover, a
right click or a tooltip: a long title has no tooltip here, and it shows in full on the Thread page. The keys of
[1.9](#19-menus-and-keys) still work when a physical keyboard is attached, and are not needed without one.

## Part 2. Development

### 2.1 Ground rules

- Read `AGENTS.md` at the repository root and follow it: worktree and cleanup rules, no options without evidence,
  no leftover experiments.
- Read `dross/desktop/TOOLKIT.md` in full before writing UI code, and `dross/desktop/README.md` "Launching" and
  "Shipping a program". Read `dross/APP-STACK.md`.
- The two programs to copy patterns from are `desktop/webb3/` (a sidebar `List`, a `Document`, menus, child
  windows, a network thread, files, tests against a fake server) and `desktop/lichess/` (the smallest native
  client with TLS, a proxy and its own QEMU test). When unsure how to do something, find how one of them does it.
- All user-visible words go in `desktop/rag/locale/en.mf2` and are used through the generated `m::` module. No
  string literals in the UI. Wording follows Part 1 exactly; where Part 1 gives no words, keep them short, plain
  and instructional, and add no status badges, slogans or infrastructure names.
- Text rules from `TOOLKIT.md` apply: byte offsets, no `str::chars` counting, everything from the server through
  `oscar_text::clean::display` before display, names through the identifier cleaning. Copy `ui/clippy.toml`'s
  `disallowed-methods` into `rag/clippy.toml`.
- `no_std + alloc` for everything but tests and examples, as webb3 is (`std` feature for tests, `app` feature for
  the program).
- Never panic on what the server sends. Malformed, missing, oversized or wrongly typed JSON is an error value.
- Format with `rustfmt --edition 2024 --config skip_children=true` on the files you touch. Never `cargo fmt --all`.
- Tests never talk to `rd.tdf.sh` or Reddit. qoi records everything it serves into the owner's private archive.
  Use the fake server. One short manual check against the real server is described in [2.10](#210-checks).
- Do not change or deploy qoi. Its API is as described here; if something is missing, write it down in
  `desktop/rag/README.md` under "Wanted from qoi" and work without it.
- Changes outside `desktop/rag/` are limited to the list in [2.9](#29-changes-outside-the-crate).

### 2.2 The qoi backend

Source: `~/dev/piPE/qoi/server.py` and `post_media.py` on pinkerton (read-only reference). Running at
`https://rd.tdf.sh` (port 443, TLS 1.3, a Let's Encrypt certificate that `desktop/webb3/ca/roots.pem` verifies;
reachable only on the tailnet).

A request with no `Origin` header is trusted. Send none. Send `Accept: application/json` on `/api/` and
`Accept: image/jpeg, image/png` on `/media`. All bodies are UTF-8 JSON with `Content-Length`.

Errors: any status ≥ 400 with `{"error": TEXT, "code": CODE?, "retry_after": SECONDS?}`. `code` is one of
`rate_limited`, `reauth_required`, `blocked`, `forbidden`, `not_found`, `challenge`, `upstream`, or absent.
Rag chooses its words from `code` and the status ([1.11](#111-accounts-the-server-and-what-goes-wrong)), and
shows `error` itself only for refused writes, as content.

| Request | Answer |
|---|---|
| `GET /api/health` | `{"ok": true}`. Local to qoi; use it for Server… Connect |
| `GET /api/me` | `{"user": {"name", "karma"} or null, "auth": {"state", …}}`. Ignore `modhash` |
| `GET /api/accounts` | `{"accounts": [NAME…], "current": NAME or null}` |
| `POST /api/account` `{"name"}` | Selects it. `{"user", "accounts", "auth"}`; 404 if unknown |
| `GET /api/subs` | `{"subs": [NAME…]}`; empty when signed out |
| `GET /api/r/GROUP?sort=&t=&after=&limit=` | `{"posts": [POST…], "after": CURSOR or "", "sort"}` |
| `GET /api/user/NAME?sort=&after=&limit=` | The same shape: that user's posts |
| `GET /api/search?q=&sub=&sort=&t=&after=&limit=` | `{"posts", "after"}` |
| `GET /api/r/GROUP/comments/LINK_ID?sort=` | `{"post": POST, "comments": [NODE…]}` |
| `GET /api/more?link=LINK_ID&parent=T1_ID&ids=A,B,C&sort=` | `{"things": [flat NODE…]}` |
| `GET /api/r/GROUP/about` | `{"name", "title"}`. Use it to check Go to Group's name and get its spelling |
| `POST /api/vote` `{"id": FULLNAME, "dir": 1, 0 or -1}` | Reddit's JSON |
| `POST /api/comment` `{"parent": FULLNAME, "text"}` | Reddit's JSON |
| `POST /api/submit` `{"sr", "title", "kind": "self" or "link", "text" or "url", "nsfw"}` | Reddit's JSON |
| `POST /api/subscribe` `{"sub", "subscribe": true or false}` | `{"ok", "sub", "subscribed"}` |
| `GET /media?u=URL` | The picture's bytes, from Reddit and imgur hosts only. `URL` percent-encoded |

- `GROUP` is a name, `a+b+c`, `all`, or `front` (the account's front page). Names match `[A-Za-z0-9_]{1,64}`,
  users `[A-Za-z0-9_-]{1,32}`. Validate before sending.
- `sort` for listings: `hot new top rising controversial best`; `t` (with `top`): `hour day week month year all`.
  For users: `hot new top controversial`. For search: `relevance hot new top comments`, `sub` a group or `all`.
  For comments: `best top new old controversial qa`. `limit` 1 to 100; Rag uses 25.
- POST bodies are `Content-Type: application/json`.
- qoi caches listings for 60 s and threads for 30 s, so Get new within that time can return the same thing.
- A successful write is HTTP 200 with Reddit's JSON. It still failed if `json.errors` is a non-empty array (each
  entry an array like `["RATELIMIT", "you are doing that too much…", "ratelimit"]`; show the second element) or
  there's a top-level `error`. A successful comment has the new comment at `json.data.things[0].data`, with
  `name`, `body`, `author`, `parent_id`, `created_utc`. If that's absent, reload the thread instead.

**POST**

```json
{"id": "t3_1abcde", "link_id": "1abcde", "title": "…", "author": "ferris", "sub": "rust",
 "score": 482, "likes": null, "comments": 96, "created": 1794500000.0,
 "permalink": "https://www.reddit.com/r/rust/comments/1abcde/…/", "path": "/r/rust/comments/1abcde/…/",
 "domain": "self.rust", "url": "https://…", "over18": false, "stickied": false, "distinguished": "",
 "hint": "text", "media": MEDIA, "selftext": "Markdown…", "selftext_html": "…", "subscribers": 300000}
```

`likes` is `true` (upvoted), `false` (downvoted) or `null`. `distinguished` is `""`, `"moderator"` or `"admin"`.
`selftext` is whole in a thread's `post` and cut at 8000 characters in listings. Ignore `selftext_html`, `thumb`,
`full`, `gallery`, `gallery_thumbs`, `video`, `video_width`, `video_height`, `yt`: they are for the web page.
A link post is one whose `hint` is `link` or whose `domain` doesn't start with `self.`.

**MEDIA** (`post.media`; `hint` equals `media.kind`)

```json
{"kind": "image", "src": "https://i.redd.it/x.jpg", "width": 4000, "height": 3000,
 "poster": "https://preview.redd.it/…width=108…", "preview": {"src": "https://preview.redd.it/…width=960…", "width": 960, "height": 720}}
{"kind": "gallery", "poster": "…", "items": [{"kind": "image", "src", "width", "height", "poster", "preview": {…}}, …]}
```

`kind` is `text`, `link`, `image`, `gallery`, `video`, `embed` or `external`. `preview` is the only picture Rag
fetches: `{src, width, height}`, at most 960 px across, or `null`. For `video`, `embed` and `external` it is a
still. With `preview` null there is no picture to show; say so with a link to `src`. Never fetch `src` or
`poster`. Fetch `preview.src` as `GET /media?u=` + the address percent-encoded.

**NODE** (a comment, in `comments` nested, in `things` flat)

```json
{"id": "t1_k1", "parent_id": "t3_1abcde", "author": "alice", "score": 120, "likes": null,
 "created": 1794503600.0, "body": "Markdown as written", "body_html": "…", "stickied": false,
 "distinguished": "", "is_op": false, "children": [NODE…], "more": {"count": 4, "ids": ["k9", "ka"], "parent_id": "t1_k1"}}
```

Use `body`; ignore `body_html`. `more`, when present, means replies are held back under this comment. A top-level
entry can also be just `{"more": {…}}`, with `parent_id` the post's fullname. `things` from `/api/more` is a flat
list of comments (no `children`; each has `parent_id`) and `{"more": {…}}` entries, in reading order.

Loading a `more`:

- Under a comment: `GET /api/more?link=LINK_ID&parent=<more.parent_id>&sort=`. The answer is that whole branch.
  Replace the comment's children with it: attach each thing under the node whose `id` is its `parent_id`, in
  order; a `more` thing attaches to its own `parent_id`'s node. Keep collapsed state by `id`.
- At the top level (`parent_id` starts with `t3_`): `GET /api/more?link=LINK_ID&ids=<more.ids joined by commas>`.
  qoi reads the thread at the first id only. Append what comes back before the row, remove from the row's ids
  every id that came back as a comment and the first id regardless, and keep the row while ids remain.

### 2.3 Crate

`dross/desktop/rag/`, package `oscar-rag`, binary `oscar-rag`. Add it to `members` and `default-members` in
`desktop/Cargo.toml`. Features and dependencies as `webb3/Cargo.toml` has them (`std` default for tests, `app`
for the program), without `ring` or `pulldown-cmark` directly.

```text
rag/
  Cargo.toml  build.rs  clippy.toml  README.md  SPEC.md
  locale/en.mf2
  src/
    lib.rs
    api.rs        Post, Media, Preview, Node, More, Me, ApiError: serde_json::Value in, typed values out, with limits
    request.rs    Request and Reply enums; a Request's method, path and body; nothing about sockets
    net.rs        the threads that ask: one queue between them, one exchange each at a time, Replies back to the UI
    model.rs      Groups, Listing, Thread, votes: all state that isn't a control. No UI types
    read.rs       what has been read: load, mark, query, save, bound
    store.rs      settings and drafts in the files directory
    reddit.rs     Reddit's additions to Markdown, and recognizing Reddit addresses
    thread_doc.rs Thread + read state -> Vec<Section> for the Document
    rows.rs       Listing + read state -> Vec<ListRow>; Groups -> Vec<ListRow>
    age.rs        seconds -> the short and long age messages
    external.rs   what happens to an address Rag can't show: today, the Link dialog
    window/       mod.rs (the main window and its loop), menus.rs, keys.rs, reply.rs, new_post.rs,
                  picture.rs, go_to.rs, server.rs, search.rs, find.rs, narrow.rs
    bin/oscar-rag.rs   bootstrap, grants, starting the thread and the window
  tests/          api.rs, model.rs, read.rs, reddit.rs, thread_doc.rs, rows.rs, window.rs, net.rs, golden.rs
  tests/harness/  a fake qoi on a std TcpListener, serving tests/fixtures
  tests/fixtures/ *.json, *.png, *.jpg: made by hand, no real Reddit content
  tests/fake_qoi.py  the same fixtures over HTTP for the QEMU test
  test-qemu.py
```

`model.rs`, `read.rs`, `rows.rs`, `thread_doc.rs`, `reddit.rs`, `api.rs` and `age.rs` hold the behavior and are
pure: no sockets, no clock reads (time is passed in), no UI handles. Most tests are against them. The window code
turns events into model calls and model state into `set_rows` / `set_sections`.

### 2.4 Threads and the network

The UI thread, and three threads that ask qoi. `TOOLKIT.md` asks only that all UI work happen on one thread and that
other threads reach it through a `Waker`; how many threads ask the server is this program's to choose. Follow
`lichess/src/net.rs` for the connection (TCP from the `network` grant, optional `resolver`, optional SOCKS5 `proxy`,
TLS when there's a `ca` grant, plain HTTP without one) and webb3's use of a `Waker` and `Event::Woken` for getting
replies back.

Three, because the first screen needs four things — who is signed in, what they're subscribed to, which accounts there
are, and the first list — and none of those can be answered out of another. One at a time is four round trips added
up, on a link where a round trip is the expensive part; asking them together is what makes the first screen wait for
one exchange instead of four. What each thread holds is a connection nobody else is using, so a slow answer leaves the
others alone (`results/http-keepalive-20261113` — on the guest the three now finish together rather than one after
another, which is the shape of it, though the link there is a process on the same machine).

- The UI sends `Request { id, generation, kind }`. One queue is shared by the threads; each takes from it and carries
  out one exchange at a time. A picture request waits behind any other kind.
- Each reply carries the request's `id` and `generation`. The model bumps a pane's generation when the user goes
  elsewhere, and drops replies from an older one. That is all cancellation is; a thread isn't interrupted.
- At most one request of each of these is outstanding: groups, listing, thread. A newer one replaces an unsent older
  one in the queue. What has already been taken from it is on its way: it is answered, and the model drops it.
- Timeouts: 10 s to connect, 30 s for an answer. Limits: 4 MiB for a JSON body, 3 MiB for a picture. Past a limit the
  exchange stops and the reply is an error.
- Connections are kept and asked again — `oscar_http::pool::Pool`, in the shared client rather than in Rag. The
  server in front of qoi agrees to this: it answers HTTP/1.1 and keeps what a client asks to keep. A connection is
  kept only when the answer ended exactly where its own framing said it would.
- Nothing is asked twice that qoi was seen to receive. A connection that had gone quiet in the meantime is not that:
  nobody read the request, so a `GET` is asked once more on a fresh one. A write never is — a comment written twice
  is two comments.
- Log one line per exchange: kind, status, bytes, milliseconds, and where the milliseconds went — `new` or `kept`,
  `connect`, `wait`, `body`. That is how a slow server is told apart from a slow link from a serial log. Never log a
  title, a name, a body or an address's query.

### 2.5 Bootstrap

`bin/oscar-rag.rs` takes, as `oscar-webb3.rs` and `oscar-lichess.rs` do:

| Name | Kind | Needed | For |
|---|---|---|---|
| `window` | channel | yes | The window server |
| `file/NotoSans-Regular.ttf`, `-Bold`, `-Italic`, `-BoldItalic`, `NotoSansMono-Regular.ttf`, and the fallback faces webb3 registers | memory | Regular yes | Text |
| `network` | service | yes | TCP |
| `resolver` | service | no | Names, when there's no proxy |
| `proxy` | value | no | SOCKS5 `ADDRESS:PORT`; it resolves names |
| `ca` | memory | no | PEM roots. With it, TLS 1.3 and only those roots. Without it, plain HTTP |
| `epoch` | value | no | Unix time at boot. Without it: no certificate can be checked, and ages don't show |
| `files` | service | no | Settings, read state, drafts |
| `rag` | value | no | `HOST` or `HOST:PORT`. Port 443 with `ca`, 80 without |
| `rag-at` | value | no | `ADDRESS:PORT` to connect to instead, the name still being what's verified |
| `width`, `height`, `locale` | values | no | From the launcher |

Print `rag: ready` to the log when the first frame is presented and `rag: closed` on exit, for tests.

### 2.6 Files

Under `.rag/` in the files directory, written whole to a temporary name and renamed. Read at start; a file that
doesn't parse is ignored and replaced at the next save.

- `settings.json`: `{"server", "group", "sorts": {GROUP: [sort, t]}, "hide_read", "groups_width", "list_height"}`.
- `read.json`: `{"posts": {"t3_…": [read_at_seconds, comments_then]}}`. At most 5000 posts; past that, drop the
  oldest by `read_at`. Saved at most once every 10 s while changes are pending, and on close.
- `drafts.json`: `{FULLNAME or "new": {"text", "title"?, "group"?, "kind"?, "url"?}}`. At most 50, each at most
  40,000 bytes; saved when a composer closes.

A comment is `new` when the post has a `read_at` and the comment's `created` is later. A post shows `N new` when
it has a `read_at` and `comments` is greater than `comments_then`. Opening a thread sets `read_at` to now and
`comments_then` to the post's `comments`, after the thread has been built with the old values.

### 2.7 Building the views

**Groups and posts** are `List`s inside `Scroll`s (`ui/src/widgets/list.rs`). Keys are stable: `front`, `all`,
`r/NAME`, `u/NAME` for groups; the post's fullname for posts; `more` for the action row. Rebuild all rows from the
model on every change and call `set_rows`; the list keeps selection, scroll and shaping by key. A post row uses
`title_lines(2)`, `bold()` and `Mark::Dot` when unread and `Mark::NoDot` when read, `trailing(age)`, one `detail`
`RichLine` with the colored parts, and `tooltip`. Headings are `ListRow::heading`, Load more is `ListRow::action`.

**The reading pane** is one `Document` (`ui/src/widgets/document.rs`) with `most_width` and `padding`. Sections:

| Key | Blocks |
|---|---|
| `post` | Title, header block (`background` panel color, `flush`), body, media |
| `comments-head` | Rule, heading, sort link |
| `c/T1_ID`, one per top-level comment | That comment and everything under it |
| `more/top` | The top-level Load more row |

One section per top-level comment means a vote, a collapse or a loaded branch reshapes only that section
(`set_section`). A comment's blocks: an author-line block with `row: Some(BlockRow { key: id, open })`, then its
body blocks with `indent` raised by its level, then its children. A blockquote inside a comment keeps `quote`.
Links carry `rag:` targets Rag understands (`rag:r/NAME`, `rag:u/NAME`, `rag:post/GROUP/LINK_ID`,
`rag:spoiler/ID/N`, `rag:sort`) or the outside address. `take_activated` after `Event::Activated` says which.

**Markdown.** webb3 already turns Markdown into `Block`s (`webb3/src/markdown.rs`, on the vendored
`pulldown-cmark`). Move that file into a new crate `desktop/markdown/` (`oscar-markdown`), with the link policy
(`safe`) and the colors it hard-codes passed in by the caller, and make webb3 use it. webb3's `tests/markdown.rs`
and goldens must pass unchanged; that is the check that the move changed nothing. Rag calls it with its own
policy. `reddit.rs` runs before it on the source text for `^`, `>!…!<`, and bare `r/` and `u/` names outside code
spans and code blocks, rewriting them into ordinary Markdown links and text.

**Pictures.** `oscar_image::decode(bytes, 960, 960)` (`image/src/lib.rs`), PNG and JPEG. Keep decoded pictures in
a cache bounded at 24 MiB of pixels, least recently shown out first; the picture window and the reading pane
share it. A block's `image` shows it. `Document` limits pictures to `THUMB_WIDTH`×`THUMB_HEIGHT` (320×240), which
is too small here: see [2.9](#29-changes-outside-the-crate).

**Colors** come from `Theme` (`ui/src/theme.rs`): `ink`, `detail_ink`, `panel`, `accent`, `link`, `selection`. It has no
red; define the one Rag uses (NSFW, a downvote) once, as a constant in `rows.rs`, and use no other colors of its own.

**Commands.** One table, `window/keys.rs`: command, menu, label message, single key, shortcut. The menu bar, the
key handling and the Keys window are all built from it, so they can't disagree. Single keys arrive as
`Event::UnhandledKey` when no control wanted them; text fields take their own keys first.

**Dialogs and windows.** Go to Group, Server and Link are `Dialog`s. Reply, New post, the picture window and Keys
are child windows (`Ui::open_child`, `Relation::Child`); nothing waits on them, and their events are handled in
the main loop as `TOOLKIT.md` "Dialogs" shows.

**Narrow layout.** At a width under 640 the three panes are pages of a `Stack` instead of children of `Split`s.
The model doesn't know which.

### 2.8 Milestones

Do them in order. Each ends with its checks passing, `cargo clippy -p oscar-rag --all-targets -- -D warnings`
clean, and one commit pushed. Don't start the next with a check failing. If a milestone can't be finished as
written, stop and report what blocks it rather than building something different.

| # | Build | Done when |
|---|---|---|
| 1 | The crate, `api.rs`, `request.rs`, fixtures | `tests/api.rs`: every fixture parses to the typed values; each kind of malformed input (wrong types, missing fields, 10 MiB of nesting, invalid UTF-8) gives an error and no panic; every Request gives the right method, path and body, with names validated and addresses percent-encoded |
| 2 | `oscar-markdown` extracted; `reddit.rs` | webb3's tests and goldens pass unchanged. `tests/reddit.rs`: each row of the table in 1.7; nothing rewritten inside code; Reddit address recognition for groups, users, posts, comments, and rejection of look-alikes (`reddit.com.evil.test`) |
| 3 | `model.rs`, `read.rs`, `rows.rs`, `age.rs` | `tests/model.rs`, `read.rs`, `rows.rs`: paging and Get new merge as 1.5 says; stale generations dropped; `more` grafting both ways as 2.2 says; votes change and revert; read marking, `N new`, the 5000 bound; rows for every detail-line case in 1.5 |
| 4 | `net.rs`, the harness, `bin/oscar-rag.rs` with a window that shows groups and posts (read-only): groups pane, sort row, post list, Load more, status line, errors with Try again | `tests/net.rs` against the harness: each endpoint, each error code, a timeout, an oversized body, a dropped connection. `tests/window.rs` (Headless, through semantics): groups appear, opening one lists posts, arrows don't load, Load more adds, each error shows its words. Native build compiles |
| 5 | `thread_doc.rs` and the reading pane: header, Markdown, comments, collapse, more, current comment, Space/N/P/J/K/C, places kept, comment sort | `tests/thread_doc.rs`: sections and blocks for the fixture thread, depth past six, tags, `new`. `tests/window.rs`: opening marks read; collapse hides and counts; more loads in place and fails in place; Space walks to the next unread post and stops with the status words; coming back restores place |
| 6 | Pictures: fetch, cache, inline, placeholder sizing, galleries, the picture window, NSFW row, failures; the Link dialog | Tests: no picture request for an NSFW post until asked, and none for list rows; cache stays in bound; an undecodable and an oversized picture each show their line; gallery steps fetch one at a time; the Link dialog shows the address, not the words |
| 7 | Menus and the command table, Keys window, zoom, Hide read, Mark read/unread/all, Go to Group, search, Find in Thread, back and forward, settings and read state on disk | Tests for each command by menu and by key; a Latin key on a non-Latin layout; settings and read state survive a restart of the model against a fake files directory; search replaces and restores the list |
| 8 | Writing: accounts menu, votes, reply window with quoting and drafts, new post, subscribe; signed-out disabling | Tests: each write's request body; success and each failure (HTTP error, `json.errors`, signed out); no resend without Send; draft kept and cleared; the new comment appears under its parent; commands disabled signed out |
| 9 | Narrow layout; goldens; the QEMU test; the launcher and image entries; `README.md` | `tests/golden.rs`: the main window with a thread open, the post list alone, a reply window and the narrow layout, each in `en`, `en-XA` and `ar-XB`. `test-qemu.py` passes. `README.md` says how to use, build, grant and test it, as `lichess/README.md` does |

### 2.9 Changes outside the crate

Only these. Each toolkit change comes with a test in the toolkit's own tests and, where it draws, a golden.

1. `desktop/Cargo.toml`: the two new members.
2. `desktop/markdown/` and webb3's use of it (milestone 2).
3. `ui/src/widgets/document.rs`: let a `Document` be given the most room a picture takes
   (`picture_bounds(width, height)`), defaulting to today's 320×240 so every existing golden is unchanged.
4. `desktop/oscar/apps.conf`: `rag oscar-rag native 960x680 files,network Rag`.
5. `desktop/tools/ship.py`, `aarch64/build-desktop.py`, and the other places `oscar-lichess` is listed
   (`grep -rn oscar-lichess dross/ --include='*.py' --include='*.rs' --include='*.conf'`): add `oscar-rag` beside
   it with the same grants, `webb3-ca` as its `ca`, and no `rag` value (the user sets the server in the program).
   Don't change a platform's builder you can't build; list those in the README instead.
6. `desktop/README.md`: one row in the component table.

If something else in the toolkit seems needed, first look for how webb3 managed without it. If it's still needed,
make the smallest addition that keeps existing goldens unchanged, and say so in the commit message.

### 2.10 Checks

Host, on every milestone, from `dross/desktop`:

```sh
cargo test -p oscar-rag
cargo test -p oscar-markdown -p oscar-webb3 -p oscar-ui          # from milestone 2 on, and after any toolkit change
cargo clippy -p oscar-rag --all-targets -- -D warnings
cargo build -p oscar-rag --no-default-features --features app --bin oscar-rag --release --target aarch64-unknown-none   # from dross/
```

Goldens follow `ui-gallery/tests/golden.rs`: compared by hash, accepted with `UPDATE_GOLDENS=1`, and looked at
before accepting. Look at every new golden picture yourself and compare it with [1.3](#13-the-window).

**QEMU.** The development VM is the AArch64 `virt` machine under HVF on pinkerton (`dross/aarch64/README.md`).
Don't run x86 guests on pinkerton: that is emulation, and it's not allowed there. `desktop/rag/test-qemu.py`:

1. Builds `oscar-rag`, the window server and session for `aarch64-unknown-none`, and stages an image with an
   `init.conf` that starts netd, the session and `oscar-rag` with `%rag=10.0.2.2:PORT`, no `ca`, and `%epoch`.
   Build on `aarch64/guest.py` and the desktop step of `aarch64/test-virtio.py`; `desktop/lichess/test-qemu.py`
   shows the shape of an app's own test (init.conf, modules, monitor socket, `screendump`, `sendkey`).
2. Starts `tests/fake_qoi.py` on the host; QEMU user networking reaches it at `10.0.2.2`.
3. Waits for `rag: ready`, then with keys through the QEMU monitor: opens a group, opens a post, pages with Space
   to the next unread post, collapses a comment, upvotes, opens Reply, types, sends, and closes the window.
4. Passes when the fake server saw exactly the expected requests in order (including the vote and comment bodies),
   a screen dump after each step differs from the one before in the pane that should have changed, the log has
   `rag: closed`, and has no `PANIC`, `panicked` or `FAILED`.
5. `--play` runs the same image with a display and leaves it up, for looking at by hand.

Keep its output under `desktop/target/rag-qemu/` and delete images when the run ends. Run it three times in a row
before calling it passing.

**By hand, once, after milestone 9**, with `--play --server rd.tdf.sh` (TLS, `webb3/ca/roots.pem` as `ca`, the
host's clock as `epoch`): open All, open one post, open one picture post, close. Don't vote, reply or post. Say in
the final report what was seen. This is the only contact with the real server.

**Measure, and write in the README**: the native binary's size; time from start to `rag: ready`; time from Enter
on a post to the thread's first frame for the largest fixture thread (500 comments); heap in use with that thread
open. These are records, not gates, except: the largest fixture thread must open and scroll without a pause the
eye notices in QEMU under HVF, and if it doesn't, find out where the time goes before changing anything.

### 2.11 Fixtures

Hand-written, in `tests/fixtures/`, shaped exactly as [2.2](#22-the-qoi-backend). No text copied from Reddit.
At least:

- `subs.json`, `me.json` (signed in), `me-out.json`, `accounts.json`.
- `listing-1.json`, `listing-2.json` (two pages by cursor), `listing-new.json` (page 1 a little later: two new
  posts, changed counts), `listing-mixed.json` (several groups, each media kind, pinned, NSFW, a 300-character
  title, titles in Arabic, Japanese and with emoji, a title with U+202E in it, an author named `[deleted]`).
- `thread-small.json` (three levels, OP, a moderator, a `more` under a comment, a top-level `more`),
  `thread-deep.json` (nine levels), `thread-big.json` (500 comments, generated by a script kept beside it),
  `thread-markdown.json` (every Markdown and Reddit construct in 1.7, a table, a very long unbroken word),
  `more-branch.json`, `more-top.json`.
- `search.json`, `about.json`, and one file per error code.
- `vote-ok.json`, `comment-ok.json`, `comment-ratelimit.json` (`json.errors`), `submit-ok.json`.
- `picture.jpg`, `picture.png` (small, made for this), `picture-bad.bin`.

### 2.12 Decisions already made

So that nobody reopens them without a reason:

| Decision | Why |
|---|---|
| A thread is one document, not an article list | Comments are short; one at a time is slower to read |
| Post list rows, not a table with columns | The toolkit has no `Table` yet, and titles need two lines |
| No thumbnails in the list | The newsreader look; and qoi archives every fetch, so the list stays cheap and private |
| Arrow keys don't load | Requests are rate limited by Reddit and recorded by qoi |
| Nothing retried automatically | qoi's own rule; Reddit punishes retries. A connection the server closed before reading the request isn't asking twice, and only a `GET` is asked again |
| Markdown from `body`, not `body_html` | A Markdown layout already exists; an HTML one doesn't |
| Sign-in stays in qoi | It needs a browser's cookies, which dross can't supply |
| Three threads asking, one queue between them | The first screen needs four things that none of the others can answer, and on a link where a round trip is the cost, one at a time is the start-up multiplied (`results/http-keepalive-20261113`) |
| Ages, not dates | dross doesn't know the user's time zone |
