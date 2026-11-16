#!/usr/bin/env python3
"""Rewrite an SDK7 bundle so that it logs where its tick goes, a system at a time.

    time_systems.py <bundle.js> <out.js>

The SDK's `update` is given a clock around each system and around the synchronous part of
sending, and every 300 ticks logs the twelve largest as `systems profile: ...` (ms per tick).
A system with no name is known by the start of its source, which is worked out once: worked
out every tick, as it was at first, it cost a long anonymous system some 0.06 ms a tick in the
guest, charged to that system's own row.
A measurement aid for the design document, 7.17: it needs `performance.now`, which the guest
and a browser's worker have.
"""
import re
import sys

source = open(sys.argv[1]).read()
pattern = re.compile(
    r"async function update\(dt\) \{\n"
    r"(\s+)await crdtSystem\.receiveMessages\(\);\n"
    r"\s+for \(const system of partialEngine\.getSystems\(\)\) \{\n"
    r"\s+const ret = system\.fn\(dt\);\n"
)
replacement = r"""async function update(dt) {
\1const __p = globalThis.__systems ??= { time: {}, ticks: 0 };
\1const __add = (name, from) => { const now = performance.now(); __p.time[name] = (__p.time[name] || 0) + now - from; return now; };
\1let __at = performance.now();
\1await crdtSystem.receiveMessages();
\1__at = __add("(receive)", __at);
\1if (++__p.ticks % 300 === 0) {
\1  const top = Object.entries(__p.time).sort((a, b) => b[1] - a[1]);
\1  const total = top.reduce((sum, entry) => sum + entry[1], 0);
\1  console.log("systems profile: total " + (total / 300).toFixed(2) + " of " + top.length + ": " + top.slice(0, 12).map(([name, time]) => name + " " + (time / 300).toFixed(2)).join(" | "));
\1  __p.time = {};
\1}
\1globalThis.__sendFrom = undefined;
\1const __names = __p.names ??= new Map();
\1for (const system of partialEngine.getSystems()) {
\1  const ret = system.fn(dt);
\1  let __name = __names.get(system.fn);
\1  if (__name === undefined) {
\1    __name = system.name || system.fn.name || "anonymous " + String(system.fn).replace(/\\s+/g, " ").slice(0, 70);
\1    __names.set(system.fn, __name);
\1  }
\1  __at = __add(__name, __at);
"""
source, count = pattern.subn(replacement, source)
send = re.compile(r"(\s+)await crdtSystem\.sendMessages\(deletedEntites\);\n")
source, sends = send.subn(
    r"""\1const __sent = crdtSystem.sendMessages(deletedEntites);
\1(globalThis.__systems ??= { time: {}, ticks: 0 }).time["(send, to its first wait)"] = (globalThis.__systems.time["(send, to its first wait)"] || 0) + performance.now() - __at;
\1await __sent;
""",
    source,
)
if count == 0 or sends == 0:
    sys.exit("this bundle's `update` is not the shape expected")

# The UI, in three parts: the component functions, the scene's and the SDK's own `UiEntity`,
# `Label` and the like, by name (React is handed each wrapped in a clock), the adapter that turns React's operations into component writes (each function of
# its host configuration likewise), and what is left of the `@dcl/react-ecs` system's time,
# which is React. Logged with the systems as `ui profile: ...`, per tick.
#
# Where a native core renders, the SDK hands it its own components to know by identity and not
# call. Those are left as they are (a clock around one would be a function the core does not
# know, and would call), so they are not among the components timed: their time is the core's,
# in what is left of the system's.
BANNER = """globalThis.__ui = { components: 0, calls: 0, elements: 0, host: {}, by: {} };
globalThis.__uiNative = (components) => {
  globalThis.__uiNativeSet = new Set(components);
  return components;
};
globalThis.__uiCreate = (original) => {
  const timed = new Map();
  return function (type) {
    globalThis.__ui.elements += 1;
    const native = globalThis.__uiNativeSet;
    if (typeof type === "function" && !(native && native.has(type)) && !(type.prototype && type.prototype.isReactComponent)) {
      let clocked = timed.get(type);
      if (!clocked) {
        const component = type;
        const name = type.name || "anonymous";
        clocked = function () {
          const from = performance.now();
          try {
            return component.apply(this, arguments);
          } finally {
            const spent = performance.now() - from;
            const ui = globalThis.__ui;
            ui.components += spent;
            ui.calls += 1;
            ui.by[name] = (ui.by[name] || 0) + spent;
          }
        };
        timed.set(type, clocked);
      }
      arguments[0] = clocked;
    }
    return original.apply(this, arguments);
  };
};
globalThis.__uiHost = (config) => {
  for (const name of Object.keys(config)) {
    const original = config[name];
    if (typeof original !== "function") continue;
    config[name] = function () {
      const from = performance.now();
      try {
        return original.apply(this, arguments);
      } finally {
        const host = globalThis.__ui.host;
        host[name] = (host[name] || 0) + performance.now() - from;
      }
    };
  }
  return config;
};
"""
# (by way of `globalThis`: the web worker runs a scene in a scope where a bare name is not
# looked up there)
source, creates = re.subn(
    r"exports\.createElement = ([\w$]+);", r"exports.createElement = globalThis.__uiCreate(\1);", source
)
source, hosts = re.subn(
    r"\(0, import_react_reconciler(\d*)\.default\)\(hostConfig\)",
    r"(0, import_react_reconciler\1.default)(globalThis.__uiHost(hostConfig))",
    source,
)
source, natives = re.subn(r"\], host, \[([\w$, ]+)\]\);", r"], host, globalThis.__uiNative([\1]));", source)
REPORT = """  const __ui = globalThis.__ui;
  const __host = Object.entries(__ui.host).sort((a, b) => b[1] - a[1]);
  console.log("ui profile: components " + (__ui.components / 300).toFixed(2) + " ms in " + Math.round(__ui.calls / 300) + " calls (" + Object.entries(__ui.by).sort((a, b) => b[1] - a[1]).slice(0, 6).map(([name, time]) => name + " " + (time / 300).toFixed(2)).join(", ") + "), " + Math.round(__ui.elements / 300) + " elements, adapter " + (__host.reduce((sum, entry) => sum + entry[1], 0) / 300).toFixed(2) + " ms (" + __host.slice(0, 2).map(([name, time]) => name + " " + (time / 300).toFixed(2)).join(", ") + ")");
  globalThis.__ui = { components: 0, calls: 0, elements: 0, host: {}, by: {} };
"""
if creates and hosts:
    marker = "  __p.time = {};\n"
    at = source.index(marker)
    source = BANNER + source[:at] + REPORT + source[at:]

open(sys.argv[2], "w").write(source)
print(
    f"{count} update loop(s), {sends} send(s) timed; UI: {creates} createElement, {hosts} adapter(s), "
    f"{natives} hand-over(s) to a native core"
)
