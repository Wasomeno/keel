# Design a webpage as a native frame

For design and critique in the native board, Keel can load its built-in
`keel-design-frames` skill on demand. You can also start a prompt with
`/keel-design-frames`. The skill uses actual Design Bank reference images,
reviews the native frame preview, and revises a meaningful issue before
presenting the final frame link. The full workflow is not needed for a blank frame.

These tools are built into Keel’s native agent runtime. See **Design Frames** under
**Settings → MCP → Installed → Built-in**. No separate agent, plugin, browser, or web
server is needed. Keep the originating desktop chat visible. Plan mode can list,
inspect, and preview frames, but cannot change the board. Other restricted
permission modes may ask for confirmation.

Each chat has its own local Design Frames board. New chats start with an empty
board, and frames created or edited in one chat do not appear in another. Open
the chat that owns a frame to reach it again. The previous shared board is
preserved on disk as a legacy archive, not automatically copied into new chats;
old unscoped references can't open an unrelated frame on a new board.

Try this prompt in a main Keel chat:

> Design one 1200 × 880 landing page for **Fieldnote**, an outdoor notebook.
> Make it a native editable Design Frame, not a screenshot, HTML, or a browser
> preview. Use a warm paper background, an evergreen headline, reticent navigation,
> a visual map made of native shapes, and a three-column feature strip. Create it in
> one scoped native layer tree. Preview it, fix the biggest issue you see, then
> name the finished frame in your reply so I can open it. Don't change other frames.

1. Discover `frame_create` (Code Mode: look up `keel-design-frames__frame_create`);
   pass the whole page as one editable tree. [Example arguments](design-frames-webpage.json).
   The same tool can create a blank frame: `{"name":"Blank","width":1200,"height":880}`.
2. Read the actual `frame.id`, name, board `x/y`, and `width/height` from its result.
   `frame_list` and `frame_inspect` support `next_offset`; inspect gives child IDs
   if you need to revise the page with `frame_edit`.
3. Call `frame_preview` with the real ID to inspect the rendered design. If needed,
   pass a frame-local `crop: {x, y, width, height}` inside the frame to check
   details. Use `frame_edit` for a substantive fix, then compare the same area.
   If the provider cannot see the image, inspect the structure and report the limit.
4. After visual review, call `frame_reference` with `{"frame_id": <actual ID>}`
   for each finished frame to include. Mention each exact returned `frame.name`
   in plain final prose. On successful completion, Keel makes the first
   unambiguous mention a blue native link. Unmatched or ambiguous references
   appear as compact links below the reply. Don't invent IDs, Markdown links, or
   URLs. Hover for the board coordinates; click to open Design Frames in the
   right panel and fit the frame.

The authoring schema supports frames, rectangles and text, nested clipping and
horizontal/vertical stacks, fills, strokes, opacity, corner radius, and typography.
Child coordinates are local to a free-layout parent. Root frames auto-position
beside existing artwork. One successful authoring call is one undo step. Layers
are literal data; there is no HTML/CSS execution, image download, asset path, shell
command, or browser publishing in these tools.
