/// <reference lib="deno.ns" />

import { flattenModelOptions } from "../js/model-menu.js";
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
        models: { state: "listed", choices: [{ name: "claude-sonnet", reasoning: true }] },
      },
      {
        account: "acct-b",
        label: "OpenAI",
        models: { state: "loading" },
      },
      {
        account: "acct-c",
        label: "Local",
        models: { state: "listed", choices: [{ name: "llama", reasoning: false }] },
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
