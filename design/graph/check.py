"""Design counterexamples only. No device access, DSP or production parser."""
from graphlib import TopologicalSorter, CycleError
from itertools import product
from pathlib import Path
import tomllib
import unittest


def order(edges):
    sorter = TopologicalSorter()
    for a, b in edges:
        sorter.add(b, a)
    return list(sorter.static_order())


def place(edges, inputs, outputs, latency=None, fixed=None, *, ownership_only=False):
    """Single-owner DAG model. Inputs/outputs are already distinct clock owners."""
    sequence = order(edges)
    fixed = dict(fixed or {})
    upstream, downstream, arrival, pad, owner = {}, {}, {}, {}, {}
    for n in sequence:
        parents = [a for a, b in edges if b == n]
        upstream[n] = {n} if n in inputs else set().union(*(upstream[a] for a in parents))
        for a in parents:
            if a in fixed:
                if fixed.setdefault(n, fixed[a]) != fixed[a]:
                    raise ValueError("owner conflict")
        if n in fixed and (n in inputs or fixed[n] not in outputs or
                           (n in outputs and n != fixed[n])):
            raise ValueError("owner conflict")
        if not ownership_only and len(upstream[n]) > 1:
            seen = set()
            for a in parents:
                if seen.intersection(upstream[a]):
                    raise ValueError("overlapping sources across queues")
                seen.update(upstream[a])
        t = max((arrival[a] for a in parents), default=0)
        if not ownership_only and len(upstream[n]) == 1 and len(parents) > 1:
            if n in outputs or n in fixed:
                raise ValueError("mix before queues required")
            for a in parents:
                pad[a, n] = t - arrival[a]
        arrival[n] = t + (latency or {}).get(n, 0)
    for n in reversed(sequence):
        children = [b for a, b in edges if a == n]
        downstream[n] = {n} if n in outputs else set().union(*(downstream[b] for b in children))
        if not upstream[n] or not downstream[n]:
            raise ValueError("unbound")
        if n in fixed:
            if downstream[n] != {fixed[n]}:
                raise ValueError("owner conflict")
            owner[n] = fixed[n]
        elif n not in outputs and len(upstream[n]) == 1:
            owner[n] = next(iter(upstream[n]))
        elif len(downstream[n]) == 1:
            owner[n] = next(iter(downstream[n]))
        else:
            raise ValueError("shared cross-clock node")
    return owner, pad


class Design(unittest.TestCase):
    def test_definition_fanout(self):
        spec = tomllib.loads(Path(__file__).with_name("voice.toml").read_text())
        edges = [(e["from"][0], e["to"][0]) for e in spec["edges"]]
        edges += [("$out", "phones"), ("$out", "writer")]
        owner, _ = place(edges, {"$in"}, {"phones", "writer"})
        self.assertEqual(owner["voice_fx"], "$in")
        self.assertEqual(sum(owner[a] != owner[b] for a, b in edges), 2)

    def test_reentry_cannot_be_a_single_execution_unit(self):
        edges = [("a", "b"), ("b", "c")]
        order(edges)
        group = lambda n: "g" if n in {"a", "c"} else n
        with self.assertRaises(CycleError):
            order([(group(a), group(b)) for a, b in edges])

    def test_hidden_writer_alias(self):
        edges = [("mic_uid", "fx"), ("fx", "mic_uid.writer")]
        with self.assertRaises(CycleError):
            order([(a, b.removesuffix(".writer")) for a, b in edges])

    def test_delay_only_at_rejoin(self):
        e = [("mic", "fx"), ("mic", "mix"), ("fx", "mix"),
             ("mix", "writer"), ("mic", "phones")]
        _, pad = place(e, {"mic"}, {"phones", "writer"}, {"fx": 88})
        self.assertEqual(pad, {("mic", "mix"): 88, ("fx", "mix"): 0})

    def test_multiple_clocks(self):
        edges = [("mic", "mix"), ("app", "mix"), ("mix", "fx"), ("fx", "x")]
        owner, pad = place(edges, {"mic", "app"}, {"x"})
        self.assertEqual(owner["fx"], "x")
        self.assertFalse(pad)
        with self.assertRaisesRegex(ValueError, "shared"):
            place(edges + [("fx", "y")], {"mic", "app"}, {"x", "y"})

    def test_fixed_output(self):
        e = [("mic", "fx"), ("fx", "gain"), ("gain", "x")]
        o, _ = place(e, {"mic"}, {"x"}, fixed={"fx": "x"})
        self.assertEqual(o["gain"], "x")
        with self.assertRaisesRegex(ValueError, "owner conflict"):
            place(e + [("gain", "y")], {"mic"}, {"x", "y"}, fixed={"fx": "x"})

    def test_independent_rings(self):
        e = [("mic", "fx"), ("fx", "x"), ("mic", "x")]
        with self.assertRaisesRegex(ValueError, "mix before"):
            place(e, {"mic"}, {"x"}, {"fx": 88})

    def test_overlapping_sources(self):
        e = [("mic", "fx"), ("mic", "x"), ("fx", "x"), ("app", "x")]
        with self.assertRaisesRegex(ValueError, "overlapping"):
            place(e, {"mic", "app"}, {"x"})
        valid = [("mic", "fx"), ("mic", "mix"), ("fx", "mix"),
                 ("mix", "x"), ("app", "x")]
        _, pad = place(valid, {"mic", "app"}, {"x"}, {"fx": 88})
        self.assertEqual(pad["mic", "mix"], 88)

    def test_exhaustive_small_dags(self):
        # Two sources, two internal nodes in topological order, two sinks.
        src, dst = {"a", "b"}, {"x", "y"}
        possible = list(product("ab", "cdxy")) + [("c", "d")] + list(product("cd", "xy"))
        checked = 0
        for bits in product((False, True), repeat=len(possible)):
            e = [p for p, on in zip(possible, bits) if on]
            if set(a for a, _ in e) != set("abcd") or set(b for _, b in e) != set("cdxy"):
                continue
            # Independent oracle: brute-force all owner assignments.
            def valid(o):
                return all(o[a] == o[b] or (o[a] in src and o[b] in dst) for a, b in e)
            fixed = {n: n for n in src | dst}
            feasible = any(valid(dict(fixed, c=c, d=d)) for c, d in product(fixed, repeat=2))
            try:
                owner, _ = place(e, src, dst, ownership_only=True)
            except ValueError:
                self.assertFalse(feasible, e)
            else:
                self.assertTrue(feasible and valid(owner), e)
            checked += 1
        print(f"Connected-to-I/O DAGs checked: {checked}")
        self.assertEqual(checked, 3112)


if __name__ == "__main__":
    unittest.main(verbosity=2)
