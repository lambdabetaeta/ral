/// <reference lib="deno.ns" />

import {
  accumulateDiffs,
  diffForFile,
  flattenModelOptions,
  isProfileReadOnly,
  pickLoginMethod,
  productWordmark,
  resolveStartOptions,
} from "../js/product.js";
import type { DiffMark } from "../js/product.js";
import type { MarkDto } from "../js/bindings/MarkDto.ts";
import type { ModelMenu } from "../js/bindings/ModelMenu.ts";
import type { ProductBootstrap } from "../js/bindings/ProductBootstrap.ts";
import type { SignInServiceInfo } from "../js/bindings/SignInServiceInfo.ts";

function equal(actual: unknown, expected: unknown) {
  if (JSON.stringify(actual) !== JSON.stringify(expected)) {
    throw new Error(`expected ${JSON.stringify(expected)}; got ${JSON.stringify(actual)}`);
  }
}

function makeBootstrap(overrides: Partial<ProductBootstrap> = {}): ProductBootstrap {
  return {
    product: "exarch",
    name: "Exarch",
    tagline: "Coding workspace agent",
    default_runtime: "host",
    default_profile: "reasonable",
    profiles: [
      { id: "reasonable", label: "Reasonable", summary: "Standard" },
      { id: "read-only", label: "Read Only", summary: "Read only" },
    ],
    logins: [
      { id: "openai-chatgpt", label: "ChatGPT", methods: ["browser"] },
      { id: "openai-codex", label: "OpenAI Codex", methods: ["browser", "device"] },
      { id: "xai-grok", label: "xAI Grok", methods: ["device"] },
    ],
    vm_available: true,
    vm_unavailable_reason: null,
    capabilities: {
      live_pages: false,
      diff_review: true,
      mid_session_model_switch: true,
    },
    ...overrides,
  };
}

Deno.test("resolveStartOptions falls back to host when VM is unavailable and respects read-only", () => {
  const vmReady = makeBootstrap({ vm_available: true });
  equal(resolveStartOptions(vmReady, "vm", "read-only"), { runtime: "vm", profile: "read-only" });
  equal(isProfileReadOnly(resolveStartOptions(vmReady, "vm", "read-only")), true);
  equal(isProfileReadOnly(resolveStartOptions(vmReady, "host", "reasonable")), false);

  const hostOnly = makeBootstrap({ vm_available: false, vm_unavailable_reason: "no hypervisor" });
  equal(resolveStartOptions(hostOnly, "vm", null), { runtime: "host", profile: "reasonable" });

  const synodLike = makeBootstrap({
    product: "synod",
    default_runtime: "vm",
    default_profile: null,
    profiles: [],
    capabilities: { live_pages: true, diff_review: false, mid_session_model_switch: false },
  });
  equal(resolveStartOptions(synodLike, "vm", "read-only"), { runtime: "vm", profile: null });
  equal(isProfileReadOnly(resolveStartOptions(synodLike, "vm", null)), false);
});

Deno.test("accumulateDiffs merges root and helper ProcessCard diffs by (tenure, rel_path)", () => {
  const acc = new Map<string, DiffMark>();
  const marks: MarkDto[] = [
    { mark: "text", spans: [] },
    {
      mark: "diff",
      path: "/work/repo/src/lib.rs",
      rel_path: "src/lib.rs",
      tenure: 0,
      hunks: [{ old: 1, new: 1, rows: [{ tag: "add", segs: [{ text: "a", emph: false }] }] }],
    },
    {
      mark: "diff",
      path: "/work/other/src/lib.rs",
      rel_path: "src/lib.rs",
      tenure: 1,
      hunks: [{ old: 1, new: 1, rows: [] }],
    },
  ];
  const helperMarks: MarkDto[] = [
    {
      mark: "diff",
      path: "src/lib.rs",
      rel_path: "src/lib.rs",
      tenure: 0,
      hunks: [{ old: 10, new: 11, rows: [{ tag: "add", segs: [{ text: "b", emph: false }] }] }],
    },
    {
      mark: "diff",
      path: "/tmp/scratch.txt",
      rel_path: "/tmp/scratch.txt",
      tenure: null,
      hunks: [{ old: 1, new: 1, rows: [] }],
    },
  ];

  equal(accumulateDiffs(acc, marks), true);
  equal(accumulateDiffs(acc, helperMarks), true);
  const hit0 = diffForFile(acc, 0, "src/lib.rs");
  equal(hit0?.path, "src/lib.rs");
  equal(hit0?.hunks.length, 2);
  equal(diffForFile(acc, 1, "src/lib.rs")?.hunks.length, 1);
  equal(diffForFile(acc, 0, "src/renamed.rs", "src/lib.rs")?.hunks.length, 2);
  equal(acc.size, 2);
});

Deno.test("pickLoginMethod resolves multi-service OAuth methods accurately", () => {
  const chatgpt: SignInServiceInfo = { id: "openai-chatgpt", label: "ChatGPT", methods: ["browser"] };
  const codex: SignInServiceInfo = { id: "openai-codex", label: "OpenAI Codex", methods: ["browser", "device"] };
  const grok: SignInServiceInfo = { id: "xai-grok", label: "xAI Grok", methods: ["device"] };

  equal(pickLoginMethod(chatgpt, "device"), "browser");
  equal(pickLoginMethod(codex, "device"), "device");
  equal(pickLoginMethod(codex, null), "browser");
  equal(pickLoginMethod(grok, "browser"), "device");
});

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
  equal(productWordmark("synod", "Synod").includes("\n"), true);
  equal(productWordmark("exarch", "Exarch").includes("\n"), true);
});
