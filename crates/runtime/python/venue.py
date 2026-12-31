# pyright: reportUndefinedVariable=false
#
# This file runs INSIDE a session: the carrier has already bound `venue` (the host's facts) and
# `on` (the activation-phase decorator), so they are globals here, not imports.
#
# The venue adapter: how a booth names its screens (ADR-0061 §2).
#
# The gateway owns the namespace. It tells the engine what prefix its UI names carry, and the
# engine hands that fact to this session as `venue`. A booth only writes the bare path, so a
# venue that chooses another prefix changes nothing in booth code.
#
#     @page("/chat")
#     def chat(where):
#         ...
#
# ONE address arrives for every page (`<namespace>location`), carrying where the person walked:
# the adapter looks the path up in this booth's own table and calls the page. The receive is
# transient — a location matters now or not at all, and no cursor is kept for it.

_ui = None
_pages = {}
__claims = []
_door = [False]
_bindings = []
_device: list = [None]
_landings = {}
_land_seq = [0]
_page_path: list = [None]
_island_scopes: list = []
# Field bindings: a signal read by ONE field of a drawn tree, addressed by JSON Pointer. A change
# rewrites that field and nothing else — the subtree is not rebuilt, so the renderer keeps its
# nodes (focus, scroll, animation) across the update.
_fields: list = []
# List bindings: a rows signal compiled onto a renderer list slot. Rows enter and leave by keyed
# `append`/`remove` — the id is the row's own, so the renderer reuses the node it already has.
_lists: list = []
_list_seq: list = [0]
# Region bindings: a conditional compiled onto a slot a box reads. A branch swap is one `set` of
# that slot — the replace unit is chosen when the page is written, never inferred from a tree.
_regions: list = []
_region_seq: list = [0]
# The data slots this drawing wrote with `set` (a page's own ops and its bindings): a slot is a
# place on a screen, so it is dropped with the screen.
_slots: list = []
# The `vals` table's names this drawing asked for — a `scope: local` source or sink builds a
# signal in the renderer's `vals` table, and unlike a data slot nothing else ever retires it (fluxen
# ADR 0058: a slot dies with its drawing). The name is recorded from the drawn tree, because that is
# the only place the ask exists: a local channel names its slot in the frame, not in an op.
_values: list = []
# Whether a page is being drawn right now. A binding made WHILE drawing belongs to that drawing; a
# binding made at module level belongs to the session and paints on every turn.
_drawing: list = [False]


def _namespace():
    global _ui
    if _ui is None:
        if not isinstance(venue, dict) or not venue.get("ui"):
            raise RuntimeError(
                "page: the venue declared no ui namespace — the gateway must supply "
                '{"ui": ...} with the session (ADR-0061 §3)'
            )
        _ui = venue["ui"]
    return _ui


# The events this SDK emits on the booth's behalf (ADR-0065 §1): the page doors answer through
# `_answer`, which publishes `<venue ui>:view`. The carrier merges this list into the booth's
# `emits` declaration, so the SDK's own emission is declared without the page script repeating it.
_declared_emits: list = []


def _mount_door():
    name = _namespace() + "location"
    _declared_emits.append(_namespace() + "view")

    @on(name, key="device", transient=True)
    def _location_door(args):
        envelope = args if isinstance(args, dict) else {}
        where = envelope.get("data")
        if not isinstance(where, dict):
            where = {}
        device = envelope.get("device")
        if isinstance(device, str) and device:
            # This session's screen. A signal drawn later (a click, a timer) speaks to it —
            # the venue types a booth's frames at ONE device, the one it is a session for.
            _device[0] = device
        hit = _pages.get(where.get("path", "/"))
        if hit is None:
            return None
        # A page turn ends the previous DRAWING: its landings, its islands, its bindings, and the
        # slots it wrote. A booth-level signal survives (it is the session's); the binding that put
        # it on a screen does not — the new drawing makes its own.
        retired = []
        _landings.clear()
        for scope in _island_scopes:
            scope.dispose()
        _island_scopes.clear()
        kept = []
        for entry in _bindings:
            if entry[4]:
                entry[3] = False
                retired.append(drop(entry[1], "data"))
            else:
                kept.append(entry)
        _bindings[:] = kept
        # The drawn tree's field bindings belonged to THAT drawing: the next one re-reads its own
        # signals, and a stale subscription would patch a path the new tree may not have.
        for entry in _fields:
            entry[3] = False
        _fields.clear()
        # Same rule for lists: the rows went with the tree, and the NAME leaves the table with it.
        for entry in _lists:
            entry[4] = False
            retired.append(drop(entry[1], "list"))
        _lists.clear()
        # A region's slot holds a branch of THIS drawing: it goes with the rest of it.
        for entry in _regions:
            entry[4] = False
            retired.append(drop(entry[1], "data"))
        _regions.clear()
        # Every data slot the drawing wrote with `set`, the page's own ops included.
        retired.extend(drop(slot, "data") for slot in _slots)
        _slots.clear()
        # The `vals` table's names: a `scope: local` channel builds a signal in the renderer,
        # and the next drawing may never name it again — so it leaves now, with the rest of this one.
        retired.extend(drop(name, "value") for name in _values)
        _values.clear()
        _drawing[0] = True
        try:
            result = hit(where)
        finally:
            _drawing[0] = False
        frames = []
        if isinstance(result, dict):
            frames.append(result)
        elif isinstance(result, list):
            frames.extend(result)
        # What the PAGE wrote belongs to this drawing; what a session-level binding paints does not.
        _slots.extend(op["slot"] for op in frames if op.get("action") == "set")
        for (sig, slot, view, live, _born) in _bindings:
            if live:
                frames.append(set(slot, view(sig.value)))
        fill = _bind_drawing(frames)
        _answer(retired + fill + frames, device)
        return result

    return _location_door


def _answer(result, device):
    """A page's answer is a frame: the renderer's action list, addressed to the screen that asked.

    Which screen: the one whose location opened the page. No address = no answer (a broadcast of
    one booth's view would land on every screen the venue has).
    """
    if result is None or not isinstance(device, str) or not device:
        return
    frames = [result] if isinstance(result, dict) else result
    if not isinstance(frames, list) or not frames:
        return
    ctx.emit(
        _aura_json.dumps(
            {
                "event": _namespace() + "view",
                "data": {"device": device, "data": frames},
            }
        )
    )


# ── the frame layer ─────────────────────────────────────────────────────────────────────────────
# The renderer's `Content` operations (fluxen): the same eight reflux writes, the reference
# (ADR-0061). A view composes these; the adapter carries the list. Shape is checked here, not in
# the renderer, so a typo fails where it is built.

_ACTIONS = frozenset(
    {"create", "tmpl", "set", "append", "remove", "move", "patch", "empty"}
)


def _slot(name, what):
    if not isinstance(name, str) or not name:
        raise ValueError(f"{what}: the slot name must be a non-empty string (got {name!r})")
    return name


def _slot_or_root(name, what):
    return "" if name == "" else _slot(name, what)


def _pointer(path, what):
    if not isinstance(path, str) or (path != "" and not path.startswith("/")):
        raise ValueError(
            f"{what}: {path!r} is not a JSON Pointer ('' or a string starting with '/')"
        )
    return path


def _position(position, what):
    if not isinstance(position, int) or isinstance(position, bool):
        raise ValueError(f"{what}: position must be an int (got {position!r})")
    return position


def create(data):
    """Replace the page's layout root."""
    return {"action": "create", "slot": "", "data": data}


def set(slot, data):
    """Replace the node in the named slot."""
    return {"action": "set", "slot": _slot(slot, "set"), "data": data}


def append(slot, data, position=0):
    """Add a row to the list slot; `position` 0 = the tail (and left off the wire)."""
    op = {"action": "append", "slot": _slot(slot, "append"), "data": data}
    position = _position(position, "append")
    if position != 0:
        op["position"] = position
    return op


def remove(slot, id):
    """Drop the row carrying `id` from the list slot."""
    if not isinstance(id, str) or not id:
        raise ValueError(f"remove: the row id must be a non-empty string (got {id!r})")
    return {"action": "remove", "slot": _slot(slot, "remove"), "id": id}


def move(slot, id, position):
    """Move the row `id` (already in the list) to `position`; always written."""
    if not isinstance(id, str) or not id:
        raise ValueError(f"move: the row id must be a non-empty string (got {id!r})")
    return {
        "action": "move",
        "slot": _slot(slot, "move"),
        "id": id,
        "position": _position(position, "move"),
    }


def _is_signal(value):
    """Whether a value is a signal — the one thing a field can subscribe to."""
    return isinstance(value, _core_api["Signal"])


def _region_slot():
    """A slot name for one conditional site: nothing else reads it, so nothing else can collide."""
    _region_seq[0] += 1
    return f"{_site_prefix()}.__when.{_region_seq[0]}"


def _region_bind(cond, slot, then_node, else_node):
    """Subscribe one box to the signal that chooses its branch.

    Both branches are built when the page is drawn, so a swap sends one of them — `set` of the
    region's own slot, which is exactly the node the box already reads. Nothing is re-derived and
    nothing is compared: the two candidates existed before the choice did.
    """
    entry = [cond, slot, then_node, else_node, True]
    drawn = [False]

    def redraw():
        chosen = then_node if cond.value else else_node
        _ = cond.value  # the read is the subscription
        if not drawn[0]:
            drawn[0] = True
            return
        if not entry[4]:
            return
        _answer([set(slot, chosen)], _device[0])

    _regions.append(entry)
    _core_api["effect"](redraw)


def _field_bind(sig, slot, pointer):
    """Subscribe one field of a drawn tree to the signal that fed it.

    The address is the wire's own: `patch` takes a slot and a JSON Pointer into the target's wire
    shape, which the renderer applies in place. Nothing compares trees: the compile pass knew the
    pointer when it drew the node.
    """
    entry = [sig, slot, pointer, True]
    drawn = [False]

    def redraw():
        value = sig.value  # the read is the subscription; the first run only sets it up
        if not drawn[0]:
            drawn[0] = True
            return
        if not entry[3]:
            return
        _answer([patch(slot, pointer, value)], _device[0])

    _fields.append(entry)
    _core_api["effect"](redraw)


def _site_prefix():
    """Where a name this drawing invents hangs: the island it was drawn in, else the page.

    An island owns everything under its prefix, so its `dispose()` can find the lists and regions a
    component made — a name hung off the page alone would survive the instance that asked for it.
    """
    scope = _current.get()
    if scope is not None:
        return scope.name
    page = (_page_path[0] or "/").strip("/").replace("/", ".") or "root"
    return f"__page__.{page}"


def _list_slot():
    """A slot name no other drawing used: a reclaimed name would meet rows it did not put there."""
    _list_seq[0] += 1
    return f"{_site_prefix()}.__rows.{_list_seq[0]}"


def _row_node(row, view, slot):
    """One row as a node with an id: the id is what `remove`/`move` name, so it cannot be absent."""
    node = view(row) if view is not None else row
    if not isinstance(node, dict):
        raise TypeError(f"rows: {row!r} did not become a node (got {node!r})")
    row_id = node.get("id")
    if not isinstance(row_id, str) or not row_id:
        raise TypeError(f"rows: a row needs a non-empty id, which is what kernels name ({node!r})")
    return node, row_id


def _list_bind(sig, slot, view, ids):
    """Subscribe a list slot to its rows signal.

    Rows enter and leave by id (`append` names the node, `remove` names the id), so the renderer
    keeps the nodes it already drew for the rows that stayed. A reorder is NOT yet compiled: the
    order of the wire's ops is a plan, and a plan nobody wrote is not worth guessing.
    """
    entry = [sig, slot, view, list(ids), True]
    drawn = [False]

    def redraw():
        rows = list(sig.value)
        if not drawn[0]:
            drawn[0] = True
            return
        if not entry[4]:
            return
        nodes = [_row_node(row, view, slot) for row in rows]
        now = [row_id for _node, row_id in nodes]
        before = entry[3]
        gone = [row_id for row_id in before if row_id not in now]
        added = [(node, row_id) for node, row_id in nodes if row_id not in before]
        ops = [remove(slot, row_id) for row_id in gone]
        ops += [append(slot, node) for node, _row_id in added]
        # The order after the wire's own ops: survivors in their old order, arrivals at the tail.
        order = [row_id for row_id in before if row_id in now]
        order += [row_id for row_id in now if row_id not in before]
        for index, row_id in enumerate(now):
            if order[index] == row_id:
                continue
            # A negative position counts inward from the head (-1 is the head), taken on the list
            # with this row lifted out — placing it at `index` is `-(index + 1)`.
            ops.append(move(slot, row_id, -(index + 1)))
            order.remove(row_id)
            order.insert(index, row_id)
        entry[3] = now
        if ops:
            _answer(ops, _device[0])

    _lists.append(entry)
    _core_api["effect"](redraw)


def _bind_drawing(frames):
    """Resolve the signals a drawing read into field bindings.

    Every slot entry a builder filled from a signal is a `_Bound` that remembers the signal; here
    the drawn tree is walked ONCE, each such field becomes a plain wire dict plus a (slot, pointer)
    subscription. Later draws see plain dicts — the walk is a compile step, not a comparison.
    """

    fill = []

    def walk(node, slot, pointer):
        for key, value in list(node.items()):
            here = f"{pointer}/{key}"
            # A local channel asks the renderer for a signal in the `vals` table (ADR-0031 §1 there:
            # `scope: local` reads/writes `ctx.vals`). Nothing else names it later, so the drawing
            # that asked is the only one who can give it back — recorded here, retired next turn.
            if key in ("slot", "dest") and isinstance(value, dict):
                for entry in value.values():
                    if not isinstance(entry, dict) or entry.get("scope") not in ("local", "both"):
                        continue
                    name = entry.get("name")
                    if isinstance(name, str) and name and name not in _values:
                        _values.append(name)
            if isinstance(value, _Region):
                fill.append(set(value.slot, value.then))
                _region_bind(value.cond, value.slot, value.then, value.otherwise)
                node[key] = dict(value)
            elif isinstance(value, _ListSource):
                # The slot the renderer reads rows from, and the appends that put them there
                # BEFORE the tree that shows them.
                rows = list(value.signal.value)
                nodes = [_row_node(row, value.view, value.slot) for row in rows]
                fill.extend(append(value.slot, row_node) for row_node, _id in nodes)
                _list_bind(value.signal, value.slot, value.view, [i for _n, i in nodes])
                node[key] = {"name": value.slot}
            elif isinstance(value, _Bound):
                node[key] = dict(value)
                _field_bind(value.signal, slot, here + value.pointer)
            elif isinstance(value, dict):
                walk(value, slot, here)
            elif isinstance(value, list):
                for index, item in enumerate(value):
                    if isinstance(item, dict):
                        walk(item, slot, f"{here}/{index}")

    for op in frames:
        if op.get("action") not in ("create", "set"):
            continue
        data = op.get("data")
        if isinstance(data, dict):
            slot = op.get("slot")
            walk(data, slot if isinstance(slot, str) else "", "")
    return fill


def patch(slot, path, value, op="replace", id=None):
    """Change one value by JSON Pointer: `slot == ""` is the root, `id` picks a list row."""
    if op not in ("replace", "append"):
        raise ValueError(f'patch: op must be "replace" or "append" (got {op!r})')
    out = {
        "action": "patch",
        "slot": _slot_or_root(slot, "patch"),
        "path": _pointer(path, "patch"),
        "op": op,
        "value": value,
    }
    if id is not None:
        if not isinstance(id, str) or not id:
            raise ValueError(f"patch: the row id must be a non-empty string (got {id!r})")
        out["id"] = id
    return out


def drop(slot, kind="list"):
    """Take a slot's NAME out of the renderer's table (fluxen ADR 0058).

    A slot's life is the drawing that asked for it. Dropping the name is what ends that life: rows
    were already gone with the tree, but the table kept an entry per drawing for the whole session.
    """
    if kind not in ("list", "data", "value"):
        raise ValueError(f'drop: kind must be "list", "data" or "value" (got {kind!r})')
    return {"action": "drop", "slot": _slot(slot, "drop"), "kind": kind}


def tmpl(name, data, params=()):
    """Register a template: a tree with `$name` holes and the names it takes."""
    if not isinstance(name, str) or not name:
        raise ValueError(f"tmpl: the name must be a non-empty string (got {name!r})")
    if isinstance(data, str):
        try:
            data = _aura_json.loads(data)
        except ValueError:
            raise ValueError(f"tmpl {name!r}: the body is not JSON") from None
    if not isinstance(data, (dict, list)):
        raise ValueError(f"tmpl {name!r}: the body must be a node or a list of them")
    names = list(params)
    if any(not isinstance(p, str) or not p for p in names):
        raise ValueError(f"tmpl {name!r}: params are names (got {names!r})")
    return {"action": "tmpl", "name": name, "params": names, "data": data}


def empty():
    """An op that does nothing."""
    return {"action": "empty"}


def draw(*operations):
    """One answer = one frame: the operations, in order, nothing wrapping them."""
    if not operations:
        raise ValueError("draw: a frame carries at least one operation")
    for op in operations:
        if not isinstance(op, dict) or op.get("action") not in _ACTIONS:
            raise ValueError(f"draw: {op!r} is not one of the frame's actions")
    return list(operations)


class _ScreenSignal(_core_api["Signal"]):
    """A signal that also draws: `.at(slot, view)` writes `view(value)` into `slot` — once when
    the page opens, and again whenever the value changes."""

    def at(self, slot, view):
        slot = _slot(slot, "at")
        drawn = [False]

        # A live flag beside the binding: disposal (an island leaving the page) has to stop the
        # redraw itself, not only forget the tuple — the effect is already subscribed. The last
        # field says whether a DRAWING made this binding: a turn ends those, and keeps the ones a
        # module-level `at` made (the session's own, painted on every turn).
        entry = [self, slot, view, True, _drawing[0]]

        def redraw():
            value = self.value  # the read is the subscription; the first run only sets it up
            if not drawn[0]:
                drawn[0] = True
                return
            if not entry[3]:
                return
            _answer([set(slot, view(value))], _device[0])

        _bindings.append(entry)
        _core_api["effect"](redraw)
        return self


def signal(value):
    """A value of this screen; `.at(slot, view)` also draws it."""
    return _ScreenSignal(value)


def _mount_landings():
    # ADR-0065: whole-segment wildcard — the landing names are `land:<n>`, so the venue's
    # marker makes the concrete event `ui:land:<n>` and `land:*` matches it.
    name = _namespace() + "land:*"

    @on(name, key="device", transient=True)
    def _landing_door(args):
        envelope = args if isinstance(args, dict) else {}
        dest = envelope.get("name")
        if not isinstance(dest, str):
            return None
        prefix = _namespace()
        if dest.startswith(prefix):
            dest = dest[len(prefix):]
        fn = _landings.get(dest)
        if fn is None:
            # A click from a page that is no longer drawn: the landing went with the turn.
            return None
        result = fn(envelope.get("data"))
        _answer(result, envelope.get("device"))
        return result

    return _landing_door


def land(fn):
    """A closure this page draws: the control carrying its name answers here, on this screen.

    Returns the BARE name — the page's node writes it as its `sink`, and the venue prefixes it on
    the way up. The address is mounted with the page door (declaration is activation-time only);
    a page turn drops every landing the previous drawing made.
    """
    _land_seq[0] += 1
    name = f"land:{_land_seq[0]}"
    _landings[name] = fn
    return name


def page(path, auth=False):
    """Register the screen at `path`; the first one mounts this booth's address.

    The claims travel with the declaration (ADR-0060): the schema carries the paths this booth
    serves, so the venue answers 404 and duplicate claims from the declaration instead of a
    second table. Two pages on one path is a startup error — one path, one owner.
    """
    if not isinstance(path, str) or not path.startswith("/"):
        raise ValueError(f"page: a path starts with '/' (got {path!r})")
    if any(c["path"] == path for c in __claims):
        raise ValueError(f"page: {path} is already drawn by this booth")

    def declare(fn):
        def declared(where):
            # The page's own identity, wherever it is called from: an island's prefix is derived
            # from the path, so the path cannot depend on the door being the caller.
            prior = _page_path[0]
            _page_path[0] = path
            try:
                return fn(where)
            finally:
                _page_path[0] = prior

        _pages[path] = declared
        __claims.append({"path": path, "auth": bool(auth)})
        if not _door[0]:
            _door[0] = True
            _mount_door()
            # The landing address is declared with the page door: `@on` is legal during activation
            # only (ADR-0043 §3), and a landing is registered at draw time — too late for a route.
            _mount_landings()
        return declared

    return declare