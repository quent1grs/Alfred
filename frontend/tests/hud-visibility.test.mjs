import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";

const source = await readFile(new URL("../app/hud/page.tsx", import.meta.url), "utf8");
const activeExpression = source.match(/const active = ([^;]+);/);
assert.ok(activeExpression, "HUD active state should be derived in the component");
const isActive = new Function("status", "cards", "subtitle", `return ${activeExpression[1]};`);

test("idle voice hides the HUD even when cards remain", () => {
  assert.equal(isActive({ state: "idle" }, [{ id: "notice" }], { text: "old subtitle" }), false);
});

test("listening voice shows the HUD", () => {
  assert.equal(isActive({ state: "listening" }, [], null), true);
});

test("all HUD elements are removed from the hit-test tree while idle", () => {
  assert.match(source, /\{active \? \(\s*<>/);
});
