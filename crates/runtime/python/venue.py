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
_door = [False]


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


def _mount_door():
    name = _namespace() + "location"

    @on(name, key="device", transient=True)
    def _location_door(args):
        envelope = args if isinstance(args, dict) else {}
        where = envelope.get("data")
        if not isinstance(where, dict):
            where = {}
        hit = _pages.get(where.get("path", "/"))
        if hit is None:
            return None
        return hit(where)

    return _location_door


def page(path):
    """Register the screen at `path`; the first one mounts this booth's address."""
    if not isinstance(path, str) or not path.startswith("/"):
        raise ValueError(f"page: a path starts with '/' (got {path!r})")

    def declare(fn):
        _pages[path] = fn
        if not _door[0]:
            _door[0] = True
            _mount_door()
        return fn

    return declare