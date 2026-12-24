import { test, describe } from "vite-plus/test";
import { deepStrictEqual, ok, strictEqual } from "node:assert";
import {
  RECOMMENDED_OFF,
  RECOMMENDED_PLUGINS,
  recommendedLabels,
  recommendedSettingsPatch,
} from "./recommendedPreset";

describe("recommended preset", () => {
  test("listed recommendations are exactly the applied set, ADHD included", () => {
    const patch = recommendedSettingsPatch() as Record<string, unknown>;
    const listed = RECOMMENDED_PLUGINS.map((plugin) => plugin.id).sort();
    const applied = Object.keys(patch)
      .filter((key) => key.endsWith("Enabled") && patch[key] === true)
      .map((key) => key.slice(0, -"Enabled".length))
      .sort();
    deepStrictEqual(applied, listed);
    ok(listed.includes("adhd"));
  });

  test("every listed plugin is activated with its recommended level", () => {
    const patch = recommendedSettingsPatch() as Record<string, unknown>;
    for (const plugin of RECOMMENDED_PLUGINS) {
      strictEqual(patch[`${plugin.id}Enabled`], true, `${plugin.id} must apply enabled`);
      for (const [key, value] of Object.entries(plugin.settings)) {
        strictEqual(patch[key], value);
      }
    }
    strictEqual(patch.adhdEnabled, true);
    strictEqual(patch.adhdLevel, "full");
    strictEqual(patch.cavemanLevel, "full");
  });

  test("keep-off modules stay off and are not listed as recommended", () => {
    const patch = recommendedSettingsPatch() as Record<string, unknown>;
    for (const key of Object.keys(RECOMMENDED_OFF)) strictEqual(patch[key], false);
    const listed = RECOMMENDED_PLUGINS.map((plugin) => plugin.id);
    ok(!listed.includes("ponytail" as never));
    ok(!listed.includes("headroom" as never));
  });

  test("header labels derive from the same list", () => {
    strictEqual(recommendedLabels(), "RTK + Caveman + ADHD");
  });
});
