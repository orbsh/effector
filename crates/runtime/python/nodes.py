# pyright: reportUndefinedVariable=false
# `land` and `venue` come from the venue prelude: both are injected into the same namespace before a
# body runs.
"""The node vocabulary a page draws with — the wire's own shapes, as builders.

The renderer (fluxen's `accrete`) parses one tagged tree: `{"type": "...", ...}` with absent keys
meaning absent fields (a `null` is meaningless on this wire). These builders are the courtesy
layer over that: keyword in, wire dict out, `None` dropped, and the *channel* keywords
(`source=`/`sink=`) folded into the wire's `Source`/`Sink` shape so a page never writes
`{"slot": ...}` by hand.

`variant=` is the token lane, and the table behind it is the VENUE's fact (`venue["tokens"]`): the
page names an intent (`muted`, `heading-1`, `card`), the venue's sheet owns the class string, and
an unknown name is refused here with the set listed — never a silently unstyled node. Same rule as
the UI namespace: the venue's words, the booth's bare names.

The shapes mirror reflux's `reflux/sdk/builders.py` — the reference SDK — node for node, so a page
written for one reads the same in the other. Not ported: pydantic validation.
"""


class _Bound(dict):
    """A `source` filled from a signal: the wire shape now, and the signal the draw pass turns
    into a field-level `patch` — so a change rewrites one field, not the whole slot.

    A dict subclass on purpose: it IS the wire's `Source` until the compile pass resolves it, so a
    builder needs no second return value and a page needs no second vocabulary.
    """

    __slots__ = ("signal", "pointer")

    def __init__(self, entry, signal, pointer="/default"):
        super().__init__(entry)
        self.signal = signal
        self.pointer = pointer


class _Region(dict):
    """A box whose content is a branch chosen by a signal (see `when`).

    The wire sees `frame(source={"slot": ...})`; the draw pass fills the slot with the chosen
    branch and subscribes to the signal, so a swap is one `set` of that slot.
    """

    __slots__ = ("slot", "cond", "then", "otherwise")

    def __init__(self, slot, cond, then, otherwise):
        super().__init__({"slot": slot})
        self.slot = slot
        self.cond = cond
        self.then = then
        self.otherwise = otherwise


class _ListSource(dict):
    """A `tiles` reading a rows SIGNAL: the slot name now, the subscription at compile time.

    The wire sees `{"slot": ...}` like any other list source; the draw pass is what turns the
    signal into keyed `append`/`remove` (see `venue._bind_drawing`).
    """

    __slots__ = ("signal", "view", "slot")

    def __init__(self, slot, signal, view):
        super().__init__({"slot": slot})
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


def as_source(value=None, default=None, constants=True):
    """A read channel — `source=`, or a node's positional value as its fallback.

    A dict is the `Source` as written (`{"slot": ...}` reads a slot, `{"default": ...}` is a
    literal); a constant is the positional fallback of a value node. A BARE STRING is refused:
    `source="list.n"` cannot say whether it means that slot or the text `list.n`, and the
    reference SDK refuses it for the same reason — a name is not typed at the point of use.
    `default` is the positional value folded in, exactly as `{slot, default}` means in the wire.
    """
    entry = _address(value, "source", "slot", constants=constants)
    if default is not None and "default" not in entry:
        entry["default"] = default
    if not entry:
        return None
    # A signal is not a value to copy: it is a field that keeps reading. The wire gets today's
    # value; the draw pass gets the subscription (see `venue._bind_drawing`). Only the constant
    # shape is wrapped — a `{"slot": ...}` address is an address, whatever came positionally.
    # `set` is this SDK's op builder, so the shape check is spelled without it.
    if len(entry) == 1 and _is_signal(entry.get("default")):
        signal = entry["default"]
        return _Bound({"default": signal.value}, signal)
    return entry


def as_sink(value=None):
    """A write channel — `sink=` names a destination; a callable is a landing point.

    A bare string is the destination: a write has nothing to default to and no literal hazard.
    A callable is the other kind of landing point — a handler written where the frame that sends
    to it is written — and it becomes this page's name for it.
    """
    if isinstance(value, str):
        return {"dest": value} if value else None
    if callable(value) and not isinstance(value, type):
        return {"dest": land(value)}
    return _address(value, "sink", "dest") or None


def _address(value, name, key, constants=False):
    """One channel's entry: a dict is the address as written, else a constant where that is one."""
    if value is None:
        return {}
    if isinstance(value, dict):
        return dict(value)
    if isinstance(value, str):
        raise TypeError(
            f'{name}= refuses a bare string ({value!r}): an address is written '
            f'{name}={{"{key}": {value!r}}}; a literal goes positionally or as '
            f'{name}={{"default": {value!r}}}'
        )
    if constants:
        return {"default": value}
    raise TypeError(
        f'{name}= takes an address dict or a constant, got {value!r} — this node has no '
        f'literal value, so write {name}={{"{key}": <name>}}'
    )


def _as_set(value):
    """A set-valued attribute (`submit`): the wire writes a list whatever the caller passed."""
    if value is None:
        return None
    return [value] if isinstance(value, str) else list(value)


def frame(*children, accept=None, draggable=None, grid=None, horizontal=None, selector=None,
          style=None, source=None, sink=None, id=None, variant=None):
    """A box: it can read a slot, carry a child list, and (with a sink) be a landing."""
    return _drop_none(
        type="frame",
        attrs=_variant(
            _drop_none(accept=accept, draggable=draggable, grid=grid, horizontal=horizontal,
                       selector=selector, style=style),
            variant,
            "frame",
        ),
        source=as_source(source, constants=False),
        sink=as_sink(sink),
        id=id,
        children=list(children) or None,
    )


def canvas(value=None, *, height=None, selector=None, width=None, source=None, options=None,
           url=None, id=None, variant=None):
    return _drop_none(
        type="canvas",
        attrs=_variant(_drop_none(height=height, selector=selector, width=width), variant, "canvas"),
        source=as_source(source, default=value),
        id=id,
        options=options,
        url=url,
    )


def forcegraph(value=None, *, height=None, selector=None, width=None, source=None, style=None,
               theme=None, id=None, variant=None):
    return _drop_none(
        type="forcegraph",
        attrs=_variant(_drop_none(height=height, selector=selector, width=width), variant,
                       "forcegraph"),
        source=as_source(source, default=value),
        theme=as_source(theme),
        id=id,
        style=style,
    )


def panel(*children, direction=None, dismiss=None, place=None, replace_header=None,
          selector=None, state=None, width=None, left=None, right=None, top=None, bottom=None,
          source=None, id=None, variant=None):
    return _drop_none(
        type="panel",
        attrs=_variant(
            _drop_none(direction=direction, dismiss=dismiss, place=place,
                       replace_header=replace_header, selector=selector, state=state,
                       width=width, left=left, right=right, top=top, bottom=bottom),
            variant,
            "panel",
        ),
        source=as_source(source, constants=False),
        id=id,
        children=list(children) or None,
    )


def loom(*children, reset=None, selector=None, sends=None, submit=None, sink=None, tag=None,
         id=None, variant=None):
    return _drop_none(
        type="loom",
        attrs=_variant(
            _drop_none(reset=reset, selector=selector, sends=sends, submit=_as_set(submit)),
            variant,
            "loom",
        ),
        sink=as_sink(sink),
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


def path(value=None, *, horizontal=None, selector=None, source=None, id=None, variant=None):
    return _drop_none(
        type="path",
        attrs=_variant(_drop_none(horizontal=horizontal, selector=selector), variant, "path"),
        source=as_source(source, default=value),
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
    return _drop_none(type="frame", source=_Region(_region_slot(), cond, then, otherwise))


def tiles(*children, rows=None, view=None, dir=None, fields=None, header=None, selector=None,
          step=None, window=None, wrap=None, source=None, id=None, variant=None):
    """One container for a slot's items: `window` says how many are on it, `step` what advances.

    Two forms, and they do not mix: static `children` (drawn once, like any other node) or `rows=`
    a rows SIGNAL whose rows become keyed list entries — `view(row)` turns one row into a node, and
    its `id` is what a later `remove` names. The list form owns its slot: the venue names it, so a
    page never spells one.
    """
    if rows is not None:
        if not _is_signal(rows):
            raise TypeError(f"tiles: rows= takes a signal of rows, got {rows!r}")
        if children or source is not None:
            raise TypeError("tiles: rows= is the list form; it takes no children and no source=")
        source = _ListSource(_list_slot(), rows, view)
        children_out = None
    else:
        source = as_source(source, constants=False)
        children_out = list(children) or None
    return _drop_none(
        type="tiles",
        attrs=_variant(
            _drop_none(dir=dir, fields=fields, header=header, selector=selector, step=step,
                       window=window, wrap=wrap),
            variant,
            "tiles",
        ),
        source=source,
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


def button(value=None, *, oneshot=False, selector=None, source=None, id=None, variant=None):
    return _drop_none(
        type="button",
        attrs=_variant(_drop_none(oneshot=oneshot, selector=selector), variant, "button"),
        source=as_source(source, default=value),
        id=id,
    )


def image(value=None, *, desc=None, height=None, selector=None, thumb=False, width=None,
          source=None, id=None, variant=None):
    return _drop_none(
        type="image",
        attrs=_variant(
            _drop_none(desc=desc, height=height, selector=selector, thumb=thumb, width=width),
            variant,
            "image",
        ),
        source=as_source(source, default=value),
        id=id,
    )


def input(*, horizontal=None, selector=None, source=None, emit=None, kind=None, multiline=None,
          placeholder=None, tag=None, id=None, variant=None):
    """A text field: `source` is what it holds, `emit` says when a change leaves."""
    return _drop_none(
        type="input",
        attrs=_variant(_drop_none(horizontal=horizontal, selector=selector), variant, "input"),
        source=as_source(source, constants=False),
        placeholder=as_source(placeholder),
        id=id,
        emit=emit,
        kind=kind,
        multiline=multiline,
        tag=tag,
    )


def picker(*, dir=None, expand=None, multiple=None, selector=None, source=None, kind=None,
           options=None, tag=None, id=None, variant=None):
    return _drop_none(
        type="picker",
        attrs=_variant(_drop_none(dir=dir, expand=expand, multiple=multiple, selector=selector),
                       variant, "picker"),
        source=as_source(source),
        options=as_source(options),
        id=id,
        kind=kind,
        tag=tag,
    )


def color(*, selector=None, source=None, emit=None, tag=None, id=None, variant=None):
    """A colour field: what it packs is the whole `L C H` triple a colour member reads."""
    return _drop_none(
        type="color",
        attrs=_variant(_drop_none(selector=selector), variant, "color"),
        source=as_source(source),
        id=id,
        emit=emit,
        tag=tag,
    )


def text(value=None, *, format=None, selector=None, source=None, id=None, variant=None):
    return _drop_none(
        type="text",
        attrs=_variant(_drop_none(format=format, selector=selector), variant, "text"),
        source=as_source(source, default=value),
        id=id,
    )