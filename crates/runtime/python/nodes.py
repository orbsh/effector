# pyright: reportUndefinedVariable=false
# `land` and `venue` come from the venue prelude: both are injected into the same namespace before a
# body runs.
"""The node vocabulary a page draws with — the wire's own shapes, as builders.

The renderer (fluxen's `accrete`) parses one tagged tree: `{"type": "...", ...}` with absent keys
meaning absent fields (a `null` is meaningless on this wire). These builders are the courtesy
layer over that: keyword in, wire dict out, `None` dropped, and the channel maps (`slot=` / `dest=`)
written in the wire's own `SlotBind` / `DestBind` shape so a page never writes `{"slot": ...}` by
hand.

`variant=` is the token lane, and the table behind it is the VENUE's fact (`venue["tokens"]`): the
page names an intent (`muted`, `heading-1`, `card`), the venue's sheet owns the class string, and
an unknown name is refused here with the set listed — never a silently unstyled node. Same rule as
the UI namespace: the venue's words, the booth's bare names.

The shapes mirror reflux's `reflux/sdk/builders.py` — the reference SDK — node for node, so a page
written for one reads the same in the other. Not ported: pydantic validation.
"""


class _Bound(dict):
    """A slot entry filled from a signal: the wire shape now, and the signal the draw pass turns
    into a field-level `patch` — so a change rewrites one field, not the whole slot.

    A dict subclass on purpose: it IS a `SlotBind` entry until the compile pass resolves it, so a
    builder needs no second return value and a page needs no second vocabulary.
    """

    __slots__ = ("signal", "pointer")

    def __init__(self, entry, signal, pointer="/default"):
        super().__init__(entry)
        self.signal = signal
        self.pointer = pointer


class _Region(dict):
    """A box whose content is a branch chosen by a signal (see `when`).

    The wire sees `frame(slot={"value": {"name": ...}})`; the draw pass fills the slot with the
    chosen branch and subscribes to the signal, so a swap is one `set` of that slot.
    """

    __slots__ = ("slot", "cond", "then", "otherwise")

    def __init__(self, slot, cond, then, otherwise):
        super().__init__({"name": slot})
        self.slot = slot
        self.cond = cond
        self.then = then
        self.otherwise = otherwise


class _ListSource(dict):
    """A `tiles` reading a rows SIGNAL: the slot name now, the subscription at compile time.

    The wire sees `{"name": ...}` like any other slot binding; the draw pass is what turns the
    signal into keyed `append`/`remove` (see `venue._bind_drawing`).
    """

    __slots__ = ("signal", "view", "slot")

    def __init__(self, slot, signal, view):
        super().__init__({"name": slot})
        self.slot = slot
        self.signal = signal
        self.view = view


def _drop_none(**kw):
    """The keyword arguments minus the `None`s; empty collapses to `None` (absent, never null)."""
    out = {k: v for k, v in kw.items() if v is not None}
    return out or None


def _tokens():
    """The venue's variant table, if it declared one: `{"text": {"muted": "muted"}, ...}`."""
    facts = globals().get("venue")
    return (facts or {}).get("tokens") or {}


def _variant(attrs, variant, tag):
    """`variant=` → `attrs.class`, through the venue's table.

    The class list is the token lane's only path, so a page never spells a class. The key sits
    where the wire's attrs put it — first everywhere except `frame`, whose `accept` comes before
    it — because the two SDKs must not disagree about a node's keys.
    """
    if variant is None:
        return attrs
    known = _tokens().get(tag) or {}
    if variant not in known:
        raise ValueError(
            f"{tag}: {variant!r} is not a variant of this type "
            f"({', '.join(sorted(known)) or 'none declared'})"
        )
    out = dict(attrs or {})
    classes = [known[variant], *out.pop("class", [])]
    if "accept" in out:
        return {"accept": out.pop("accept"), "class": classes, **out}
    return {"class": classes, **out}


def _maybe_bound(entry):
    """Wrap a constant entry whose default is a signal; leave address entries alone."""
    if len(entry) == 1 and "default" in entry and _is_signal(entry.get("default")):
        signal = entry["default"]
        return _Bound({"default": signal.value}, signal)
    return entry


def _slot_entry(value, key, constants):
    """One `slot` map entry: a `SlotBind` dict, or a positional constant as `default`."""
    if isinstance(value, (_Bound, _Region, _ListSource)):
        return value
    if value is None:
        return {}
    if isinstance(value, dict):
        return _maybe_bound(dict(value))
    if isinstance(value, str):
        raise TypeError(
            f'slot= refuses a bare string ({value!r}): an address is written '
            f'slot={{{key!r}: {{"name": {value!r}}}}}; a literal is '
            f'slot={{{key!r}: {{"default": {value!r}}}}} or the positional value'
        )
    if constants:
        return _maybe_bound({"default": value})
    raise TypeError(
        f'slot= takes a binding dict ({{"name": ...}}) or a constant, got {value!r} — '
        f'this node has no literal value, so write slot={{{key!r}: {{"name": <slot>}}}}'
    )


def slot_map(slot=None, *, default_key=None, default=None, constants=True):
    """Normalize one `slot` map; a positional constant becomes its `default` binding.

    Entries are the wire's `SlotBind` shape (`default, name, path, scope`). A bare string is
    refused because it cannot say whether it means a slot name or the text itself; write
    `{"name": ...}` or `{"default": ...}` explicitly. `default_key` is the channel key a positional
    value lowers to (`value` here) — it is the builder's only convenience, not a legacy keyword.
    """
    if slot is not None and not isinstance(slot, dict):
        raise TypeError(f"slot= takes a slot map (dict), got {type(slot).__name__}")
    entries = {}
    for key, value in (slot or {}).items():
        entry = _slot_entry(value, key, constants)
        if entry:
            entries[key] = entry
    if default_key is not None and default is not None:
        entry = entries.get(default_key)
        if entry is None:
            entries[default_key] = _maybe_bound({"default": default})
        elif not isinstance(entry, (_Bound, _Region, _ListSource)):
            entry = dict(entry)
            if "default" not in entry:
                entry["default"] = default
                entries[default_key] = _maybe_bound(entry)
            else:
                entries[default_key] = _maybe_bound(entry)
    return entries or None


def _dest_entry(value, key):
    """One `dest` map entry: a `DestBind` dict; a bare string names a destination; a callable is
    a landing point named per page."""
    if value is None:
        return {}
    if isinstance(value, str):
        return {"name": value} if value else {}
    if callable(value) and not isinstance(value, type):
        return {"name": land(value)}
    if isinstance(value, dict):
        return dict(value)
    raise TypeError(
        f'dest= takes a destination string, a callable landing point, or a binding dict, '
        f'got {value!r} for {key!r}'
    )


def dest_map(dest=None):
    """Normalize one `dest` map to the wire's `DestBind` entries."""
    if dest is not None and not isinstance(dest, dict):
        raise TypeError(f"dest= takes a dest map (dict), got {type(dest).__name__}")
    entries = {}
    for key, value in (dest or {}).items():
        entry = _dest_entry(value, key)
        if entry:
            entries[key] = entry
    return entries or None


def _as_set(value):
    """A set-valued attribute (`submit`): the wire writes a list whatever the caller passed."""
    if value is None:
        return None
    return [value] if isinstance(value, str) else list(value)


def frame(*children, accept=None, draggable=None, grid=None, horizontal=None, selector=None,
          style=None, slot=None, dest=None, id=None, variant=None):
    """A box: it can read a slot, carry a child list, and (with a dest) be a landing."""
    return _drop_none(
        type="frame",
        attrs=_variant(
            _drop_none(accept=accept, draggable=draggable, grid=grid, horizontal=horizontal,
                       selector=selector, style=style),
            variant,
            "frame",
        ),
        slot=slot_map(slot, constants=False),
        dest=dest_map(dest),
        id=id,
        children=list(children) or None,
    )


def canvas(value=None, *, height=None, selector=None, width=None, slot=None, options=None,
           url=None, id=None, variant=None):
    return _drop_none(
        type="canvas",
        attrs=_variant(_drop_none(height=height, selector=selector, width=width), variant, "canvas"),
        slot=slot_map(slot, default_key="value", default=value),
        id=id,
        options=options,
        url=url,
    )


def forcegraph(value=None, *, height=None, selector=None, width=None, slot=None, style=None,
               theme=None, id=None, variant=None):
    slot_field = slot_map(slot, default_key="value", default=value)
    if theme is not None:
        theme_entry = _slot_entry(theme, "theme", True)
        if theme_entry:
            slot_field = {**(slot_field or {}), "theme": theme_entry}
    return _drop_none(
        type="forcegraph",
        attrs=_variant(_drop_none(height=height, selector=selector, width=width), variant,
                       "forcegraph"),
        slot=slot_field,
        id=id,
        style=style,
    )


def panel(*children, direction=None, dismiss=None, place=None, replace_header=None,
          selector=None, state=None, width=None, left=None, right=None, top=None, bottom=None,
          slot=None, id=None, variant=None):
    return _drop_none(
        type="panel",
        attrs=_variant(
            _drop_none(direction=direction, dismiss=dismiss, place=place,
                       replace_header=replace_header, selector=selector, state=state,
                       width=width, left=left, right=right, top=top, bottom=bottom),
            variant,
            "panel",
        ),
        slot=slot_map(slot, constants=False),
        id=id,
        children=list(children) or None,
    )


def loom(*children, reset=None, selector=None, sends=None, submit=None, dest=None, tag=None,
         id=None, variant=None):
    return _drop_none(
        type="loom",
        attrs=_variant(
            _drop_none(reset=reset, selector=selector, sends=sends, submit=_as_set(submit)),
            variant,
            "loom",
        ),
        dest=dest_map(dest),
        id=id,
        children=list(children) or None,
        tag=tag,
    )


def svg(*children, height=None, selector=None, width=None, id=None, variant=None):
    return _drop_none(
        type="svg",
        attrs=_variant(_drop_none(height=height, selector=selector, width=width), variant, "svg"),
        id=id,
        children=list(children) or None,
    )


def path(value=None, *, horizontal=None, selector=None, slot=None, id=None, variant=None):
    return _drop_none(
        type="path",
        attrs=_variant(_drop_none(horizontal=horizontal, selector=selector), variant, "path"),
        slot=slot_map(slot, default_key="value", default=value),
        id=id,
    )


def when(cond, then, *, otherwise):
    """A conditional as a REGION: a box that draws one of two nodes, chosen by a signal.

    Both branches are built when the page is written, so the replace unit is a slot named here —
    a swap is `set` of that slot, not a re-derived tree. Both are required: a conditional with no
    other branch is an append that happens sometimes, which is a different thing (and a different
    compile); saying so beats guessing which one was meant.
    """
    if not _is_signal(cond):
        raise TypeError(f"when: the condition must be a signal, got {cond!r}")
    for name, node in (("then", then), ("otherwise", otherwise)):
        if not isinstance(node, dict):
            raise TypeError(f"when: {name}= must be a node, got {node!r}")
    return _drop_none(type="frame", slot={"value": _Region(_region_slot(), cond, then, otherwise)})


def tiles(*children, rows=None, view=None, dir=None, fields=None, header=None, selector=None,
          step=None, window=None, wrap=None, slot=None, id=None, variant=None):
    """One container for a slot's items: `window` says how many are on it, `step` what advances.

    Two forms, and they do not mix: static `children` (drawn once, like any other node) or `rows=`
    a rows SIGNAL whose rows become keyed list entries — `view(row)` turns one row into a node, and
    its `id` is what a later `remove` names. The list form owns its slot: the venue names it, so a
    page never spells one.
    """
    if rows is not None:
        if not _is_signal(rows):
            raise TypeError(f"tiles: rows= takes a signal of rows, got {rows!r}")
        if children or slot is not None:
            raise TypeError("tiles: rows= is the list form; it takes no children and no slot=")
        slot_field = {"value": _ListSource(_list_slot(), rows, view)}
        children_out = None
    else:
        slot_field = slot_map(slot, constants=False)
        children_out = list(children) or None
    return _drop_none(
        type="tiles",
        attrs=_variant(
            _drop_none(dir=dir, fields=fields, header=header, selector=selector, step=step,
                       window=window, wrap=wrap),
            variant,
            "tiles",
        ),
        slot=slot_field,
        id=id,
        children=children_out,
    )


def entry(*children, horizontal=None, selector=None, id=None, variant=None):
    """One item — the row `tiles` turns a projected entry into."""
    return _drop_none(
        type="entry",
        attrs=_variant(_drop_none(horizontal=horizontal, selector=selector), variant, "entry"),
        id=id,
        children=list(children) or None,
    )


def button(value=None, *, oneshot=False, selector=None, slot=None, id=None, variant=None):
    return _drop_none(
        type="button",
        attrs=_variant(_drop_none(oneshot=oneshot, selector=selector), variant, "button"),
        slot=slot_map(slot, default_key="value", default=value),
        id=id,
    )


def image(value=None, *, desc=None, height=None, selector=None, thumb=False, width=None,
          slot=None, id=None, variant=None):
    return _drop_none(
        type="image",
        attrs=_variant(
            _drop_none(desc=desc, height=height, selector=selector, thumb=thumb, width=width),
            variant,
            "image",
        ),
        slot=slot_map(slot, default_key="value", default=value),
        id=id,
    )


def input(*, horizontal=None, selector=None, slot=None, emit=None, kind=None, multiline=None,
          tag=None, id=None, variant=None):
    """A text field: `slot.value` is what it holds, `emit` says when a change leaves."""
    return _drop_none(
        type="input",
        attrs=_variant(_drop_none(horizontal=horizontal, selector=selector), variant, "input"),
        slot=slot_map(slot, constants=False),
        id=id,
        emit=emit,
        kind=kind,
        multiline=multiline,
        tag=tag,
    )


def picker(*, dir=None, expand=None, multiple=None, selector=None, slot=None, kind=None,
           tag=None, id=None, variant=None):
    return _drop_none(
        type="picker",
        attrs=_variant(_drop_none(dir=dir, expand=expand, multiple=multiple, selector=selector),
                       variant, "picker"),
        slot=slot_map(slot),
        id=id,
        kind=kind,
        tag=tag,
    )


def color(*, selector=None, slot=None, emit=None, tag=None, id=None, variant=None):
    """A colour field: what it packs is the whole `L C H` triple a colour member reads."""
    return _drop_none(
        type="color",
        attrs=_variant(_drop_none(selector=selector), variant, "color"),
        slot=slot_map(slot),
        id=id,
        emit=emit,
        tag=tag,
    )


def text(value=None, *, format=None, selector=None, slot=None, id=None, variant=None):
    return _drop_none(
        type="text",
        attrs=_variant(_drop_none(format=format, selector=selector), variant, "text"),
        slot=slot_map(slot, default_key="value", default=value),
        id=id,
    )
