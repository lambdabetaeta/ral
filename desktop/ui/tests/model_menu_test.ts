/// <reference lib="deno.ns" />

import { chosen, flattenModelOptions, rememberedOr } from "../js/model-menu.js";
import type { ModelMenu } from "../js/bindings/ModelMenu.ts";

function equal(actual: unknown, expected: unknown) {
  if (JSON.stringify(actual) !== JSON.stringify(expected)) {
    throw new Error(`expected ${JSON.stringify(expected)}; got ${JSON.stringify(actual)}`);
  }
}

Deno.test("flattenModelOptions builds switcher choices from listed accounts only", () => {
  const menu: ModelMenu = {
    providers: [
      {
        account: "acct-a",
        label: "Anthropic",
        models: { state: "listed", choices: [{ name: "claude-sonnet", reasoning: true, sees: true }] },
      },
      {
        account: "acct-b",
        label: "OpenAI",
        models: { state: "loading" },
      },
      {
        account: "acct-c",
        label: "Local",
        models: { state: "listed", choices: [{ name: "llama", reasoning: false, sees: true }] },
      },
    ],
    efforts: ["low", "medium", "high"],
    default_effort: "medium",
  };
  const opts = flattenModelOptions(menu);
  equal(opts.map((o) => [o.key, o.model, o.reasoning]), [
    ["acct-a", "claude-sonnet", true],
    ["acct-c", "llama", false],
  ]);
  equal(flattenModelOptions(null), []);
});

Deno.test("a draft takes the remembered model once it is listed, and not before", () => {
  const menu = (models: ModelMenu["providers"][number]["models"]): ModelMenu => ({
    providers: [{ account: "acct-a", label: "Anthropic", models }],
    efforts: ["low", "high"],
    default_effort: "low",
  });
  const listed = menu({ state: "listed", choices: [{ name: "kept", reasoning: true, sees: true }] });
  const remembered = { account: "acct-a", model: "kept", effort: null };
  const standing = { account: "acct-b", model: "other", effort: "high" };
  equal(rememberedOr(listed, remembered, standing), { ...remembered, effort: "high" });
  equal(rememberedOr(menu({ state: "loading" }), remembered, standing), standing);
  equal(rememberedOr(listed, { ...remembered, model: "gone" }, null), null);
});

Deno.test("a choice travels whole until another model is picked", () => {
  const standing = { account: "acct-a", model: "kept", effort: "low", via: ["upstream"] };
  equal(chosen(standing, "acct-a", "kept", "high"), { ...standing, effort: "high" });
  equal(chosen(standing, "acct-a", "other", "low"), { account: "acct-a", model: "other", effort: "low" });
  equal(chosen(standing, "acct-b", "kept", "low"), { account: "acct-b", model: "kept", effort: "low" });
});
