# The MVVM core (ADR-0061 §2): state, signals, effects — and no name of any kind. It never sees
# an event, a prefix or a gateway; the venue adapter beside this file binds its values to the
# names a particular venue speaks. That is why this file is testable with no engine at all.
#
#     count = signal(0)                      # a value
#     count.value                            # reading inside an effect subscribes
#     count.value = 1                        # writing notifies
#     double = computed(lambda: count.value * 2)
#     effect(lambda: ...)                    # runs now, and again when what it read changes
#
# Reading is what subscribes; there is no declared dependency list. A computed that recomputes to
# the value it already had tells nobody — a filter that changes nothing draws nothing.

from contextvars import ContextVar as _ContextVar

_reader = _ContextVar("_reader")
_depth = [0]
_pending = []


def _same(a, b):
    try:
        return bool(a == b)
    except Exception:
        return a is b


class _Tracker:
    __slots__ = ("deps",)

    def __init__(self):
        self.deps = []

    def _untrack(self):
        for dep in self.deps:
            try:
                dep._readers.remove(self)
            except ValueError:
                pass
        self.deps = []

    def _track(self, source):
        if source not in self.deps:
            self.deps.append(source)
            source._readers.append(self)


class _Effect(_Tracker):
    __slots__ = ("fn", "queued")

    def __init__(self, fn):
        super().__init__()
        self.fn = fn
        self.queued = False
        self.run()

    def run(self):
        self.queued = False
        self._untrack()
        token = _reader.set(self)
        try:
            self.fn()
        finally:
            _reader.reset(token)

    def _invalidate(self):
        if _depth[0]:
            if not self.queued:
                self.queued = True
                _pending.append(self)
        else:
            self.run()


class Signal:
    """A value. `.value` reads (subscribing inside an effect) and writes (notifying readers)."""

    __slots__ = ("_value", "_readers")

    def __init__(self, value):
        self._value = value
        self._readers = []

    @property
    def value(self):
        reader = _reader.get(None)
        if reader is not None:
            reader._track(self)
        return self._value

    @value.setter
    def value(self, new):
        if _same(new, self._value):
            return
        self._value = new
        for reader in list(self._readers):
            reader._invalidate()


class Computed(_Tracker):
    """A value derived from others: recomputed when a source it read goes stale, and passed on
    only when it comes out different."""

    __slots__ = ("fn", "_value", "_readers", "_has")

    def __init__(self, fn):
        super().__init__()
        self.fn = fn
        self._value = None
        self._readers = []
        self._has = False

    @property
    def value(self):
        if not self._has:
            self._recompute()
        reader = _reader.get(None)
        if reader is not None:
            reader._track(self)
        return self._value

    def _recompute(self):
        self._untrack()
        token = _reader.set(self)
        try:
            new = self.fn()
        finally:
            _reader.reset(token)
        if self._has and _same(new, self._value):
            return
        self._value = new
        self._has = True
        for reader in list(self._readers):
            reader._invalidate()

    def _invalidate(self):
        # Nobody listening: recompute on the next read (lazy). With readers: recompute NOW, so a
        # value that did not change stops here instead of waking an effect that would redraw.
        if self._has and not self._readers:
            self._has = False
            return
        self._recompute()


def signal(value):
    """A value of the page's own."""
    return Signal(value)


def computed(fn):
    """A value derived from others; equal results are not passed on."""
    return Computed(fn)


def effect(fn):
    """Code that read something: runs now, and again whenever what it read changes."""
    return _Effect(fn)


class batch:
    """One propagation round: writes inside the block notify each reader once."""

    def __enter__(self):
        _depth[0] += 1
        return self

    def __exit__(self, *_):
        _depth[0] -= 1
        if _depth[0] == 0:
            while _pending:
                _pending.pop(0).run()
        return False


_core_api = {
    "Signal": Signal,
    "Computed": Computed,
    "signal": signal,
    "computed": computed,
    "effect": effect,
    "batch": batch,
}