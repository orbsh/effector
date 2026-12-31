# pyright: reportUndefinedVariable=false
# Runs inside a session beside `venue.py`: `_bindings`, `_page_path` and the draw helpers are the
# same module namespace, not imports.
"""Islands (ADR-0059 §4): a page is routing and layout; an ISLAND is the MVVM scope.

A page mounts instances; each instance owns a slot prefix derived from the page path and its own
key, so two instances cannot share a slot by accident and the same component can be mounted twice
on one page. Nested islands chain their parents' names.

    @island
    def card(scope, props):
        count = signal(0)
        count.at(scope / "count", lambda value: text(str(value)))
        return frame(text(props["title"]), button("+", dest={"value": land(lambda v: (count.set(count.value + 1), [])[1])}))

    @page("/list")
    def listing(where):
        return [create(frame(mount(card, key="row-1", props={"title": "one"})))]

`dispose()` drops every binding under the prefix: the instance's drawings stop. A page turn
disposes the islands the previous drawing mounted — an instance that is no longer on the page has
no state to keep (reflux's `IslandScope.dispose`, the reference).
"""

from contextvars import ContextVar

# The island being rendered, for nesting: a child's name hangs off its parent's. The annotation is
# a checker's convenience — "no scope yet" is None at run time.
# pyright: ignore[reportArgumentType]
_current = ContextVar("venue_island", default=None)


def _scope_name(path, key):
    """A stable scope name: page path, then the instance key, under one reserved prefix."""
    if not isinstance(key, str) or not key:
        raise ValueError(f"island: the key must be a non-empty string (got {key!r})")
    page = (path or "/").strip("/").replace("/", ".") or "root"
    return f"__islands__.{page}.{key}"


class IslandScope:
    """The slot prefix one island instance owns: `scope / "name"` is a slot under it."""

    __slots__ = ("name", "path", "key")

    def __init__(self, path, key, parent=None):
        if not isinstance(key, str) or not key:
            raise ValueError(f"island: the key must be a non-empty string (got {key!r})")
        self.path = path or "/"
        self.key = key
        self.name = f"{parent.name}.{key}" if parent is not None else _scope_name(path, key)

    def __truediv__(self, segment):
        if not isinstance(segment, str) or not segment:
            raise ValueError(
                f"island: a slot segment must be a non-empty string (got {segment!r})"
            )
        return f"{self.name}.{segment}"

    def dispose(self):
        """Stop every drawing under this instance's prefix.

        State on a closure is the component's own and dies with it; what lives in the session are
        the bindings between signals and slots, and they come in four kinds — a plain binding, a
        field inside a drawn node, a list's rows, a conditional's branch. All four hang off the
        prefix, so one walk stops all of them; a kind left out would keep answering for an instance
        that is gone.

        The entries stay in their collections on purpose: the door's turn retires each of them and
        owes the slot a `drop`, and a name taken out here would be gone before anything said so.
        """
        prefix = self.name

        def mine(slot):
            return slot == prefix or slot.startswith(prefix + ".")

        for entry in _bindings:
            if mine(entry[1]):
                entry[3] = False
        for collection, live in ((_fields, 3), (_lists, 4), (_regions, 4)):
            for entry in collection:
                if mine(entry[1]):
                    entry[live] = False

    def __repr__(self):
        return f"IslandScope({self.name!r})"


def island(fn):
    """Mark a function as a component `mount(...)` can render."""
    fn.__venue_island__ = True
    return fn


def mount(component, key, props=None):
    """Render one island instance into the page being drawn."""
    if not callable(component) or not getattr(component, "__venue_island__", False):
        raise TypeError(
            f"mount(...) needs a function declared with @island, got {component!r}"
        )
    if props is not None and not isinstance(props, dict):
        raise TypeError(f"island: props must be a dict, got {type(props).__name__}")
    scope = IslandScope(_page_path[0], key, parent=_current.get())
    _island_scopes.append(scope)
    token = _current.set(scope)
    try:
        node = component(scope, props or {})
    finally:
        _current.reset(token)
    if node is None:
        raise TypeError(f"island {getattr(component, '__name__', component)!r} returned None")
    return node