#!/usr/bin/env python3
"""Translate every shader module to Metal with naga and flag constructs the
Metal compiler rejects although Vulkan accepts them.

naga stores a vec3 struct member as a packed vector when a scalar member
follows it, and `as_type<uint3>(packed_int3)` does not compile on Metal.
naga unpacks the member for ordinary arithmetic but not for `bitcast` or
shifts, so WGSL must bind such a member to a `let` first (see cache.wgsl
and lighting.wgsl). This script catches the generated pattern without a
Mac. Requires `cargo install naga-cli --version 30.0.1 --locked`
(the naga version in Cargo.lock).

Usage: scripts/metal_check.py [shaders_dir]   (exit 1 if any site is found)
"""

import glob
import os
import re
import shutil
import subprocess
import sys
import tempfile

NAGA = shutil.which("naga") or os.path.expanduser("~/.cargo/bin/naga")
INCLUDE = re.compile(r'\s*#include\s+"([^"]+)"')
# A bitcast whose operand is a bare struct member (optionally followed by
# an operator), as naga writes it. Only a three-wide one: a bitcast keeps
# the width and only vec3 members are packed (a vec2 member that shares a
# packed member's name in another struct is fine).
SUSPECT = re.compile(r"as_type<metal::[a-z]+3>\(\(*([A-Za-z_0-9]+\.[A-Za-z_0-9]+)([^A-Za-z_0-9(]|$)")
PACKED = re.compile(r"metal::packed_\w+ (\w+);")
# A struct, and a program-scope constant of a struct type: one with a
# packed member needs a global constructor, which Metal rejects
# ("cannot have global constructors"). Write such a value as a function.
STRUCT = re.compile(r"^struct (\w+) \{\n(.*?)^\};", re.M | re.S)
GLOBAL = re.compile(r"^constant (\w+) (\w+) = ", re.M)


# Pipelines with a hardware ray-query variant: their source
# with trace_rq.wgsl in place of trace_backend.wgsl behind the enable
# directive (Rust: passes::TraceBackend::RayQuery). Checked as "name (rq)".
RQ_VARIANTS = ["lighting.wgsl", "fog.wgsl", "fog_emissive.wgsl", "emissive.wgsl"]
RQ_PRELUDE = "enable wgpu_ray_query;\n"
RQ_ALIASES = {"trace_backend.wgsl": "trace_rq.wgsl"}


def compose(shaders, root, aliases=None):
    seen = set()
    aliases = aliases or {}

    def load(name):
        name = aliases.get(name, name)
        if name in seen:
            return ""
        seen.add(name)
        out = []
        with open(os.path.join(shaders, name)) as f:
            for line in f:
                m = INCLUDE.match(line)
                out.append(load(m.group(1)) if m else line)
        return "".join(out)

    return load(root)


def main():
    shaders = sys.argv[1] if len(sys.argv) > 1 else os.path.join(os.path.dirname(__file__), "..", "crates", "lithium-render", "shaders")
    if not os.path.exists(NAGA):
        print(f"naga not found at {NAGA}: cargo install naga-cli --version 30.0.1 --locked", file=sys.stderr)
        return 2
    bad = 0
    with tempfile.TemporaryDirectory() as tmp:
        paths = sorted(glob.glob(os.path.join(shaders, "*.wgsl")))
        # A file another shader includes is checked as part of it (it may
        # hold an entry of that module, as reflect.wgsl does lighting's).
        included = set()
        for p in paths:
            with open(p) as f:
                included.update(re.findall(r'^\s*#include\s+"([^"]+)"', f.read(), re.M))
        jobs = [(os.path.basename(p), None) for p in paths if os.path.basename(p) not in included or not re.search(r"@(compute|vertex|fragment)", open(p).read())]
        jobs += [(n, "rq") for n in RQ_VARIANTS]
        for name, variant in jobs:
            if variant == "rq":
                src = RQ_PRELUDE + compose(shaders, name, RQ_ALIASES)
                label = f"{name} (rq)"
            else:
                src = compose(shaders, name)
                label = name
            if not re.search(r"@(compute|vertex|fragment)", src):
                continue
            wgsl = os.path.join(tmp, name if variant is None else f"rq_{name}")
            msl = wgsl + ".metal"
            with open(wgsl, "w") as f:
                f.write(src)
            # Metal ray queries need MSL 2.4 (Apple Silicon, macOS 12); MSL 2.0
            # is the baseline for the rest (naga's default, 1.0, lacks
            # instance_index, which view_model.wgsl uses).
            version = "2.4" if variant == "rq" else "2.0"
            extra = ["--metal-version", version]
            r = subprocess.run([NAGA, *extra, wgsl, msl], capture_output=True, text=True)
            if r.returncode != 0:
                print(f"{label}: naga failed\n{r.stderr[-800:]}")
                bad += 1
                continue
            with open(msl) as f:
                text = f.read()
            packed = set(PACKED.findall(text))
            packed_structs = {m.group(1) for m in STRUCT.finditer(text) if PACKED.search(m.group(2))}
            ctors = [
                (text.count("\n", 0, m.start()) + 1, text[m.start() : text.find("\n", m.start())][:160])
                for m in GLOBAL.finditer(text)
                if m.group(1) in packed_structs
            ]
            sites = [
                (i + 1, line.strip()[:160])
                for i, line in enumerate(text.splitlines())
                for m in SUSPECT.finditer(line)
                if m.group(1).split(".")[1] in packed
            ]
            problems = []
            if sites:
                problems.append(f"{len(sites)} Metal-breaking bitcast(s) of a packed member")
            if ctors:
                problems.append(f"{len(ctors)} program-scope constant(s) of a packed struct")
            print(f"{label}: {'; '.join(problems) or 'ok'}")
            for lineno, line in sites + ctors:
                print(f"    msl:{lineno}: {line}")
            bad += len(sites) + len(ctors)
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
