/// <reference lib="deno.ns" />

import { $, answers, asked, element } from "./page.ts";
import { loadProduct } from "../js/product.js";
import { openAccounts } from "../js/accounts.js";

/** Every element made, each holding its children, so that the list's inputs can be found. */
// deno-lint-ignore no-explicit-any
const made: any[] = [];
// deno-lint-ignore no-explicit-any
function node(tag: string, el: any = element()) {
  el.tag = tag;
  el.kids = [];
  el.append = el.appendChild = (...kids: unknown[]) => el.kids.push(...kids);
  el.replaceChildren = (...kids: unknown[]) => el.kids = kids;
  // deno-lint-ignore no-explicit-any
  el.querySelectorAll = (sought: string): any[] =>
    // deno-lint-ignore no-explicit-any
    el.kids.flatMap((kid: any) => [...(kid.tag === sought ? [kid] : []), ...kid.querySelectorAll(sought)]);
  made.push(el);
  return el;
}

const settled = () => new Promise((done) => setTimeout(done));

Deno.test("no input keeps a key that was saved while another save ran", async () => {
  globalThis.document.createElement = node as unknown as typeof document.createElement;
  const list = node("div", $("accounts-list"));
  const listed = {
    accounts: ["a", "b"].map((id) => ({ id, label: id, endpoint: id, source: "none" })),
    vault: "",
    protocols: [],
    unread: [],
  };
  answers.bootstrap = { logins: [] };
  answers.list_accounts = listed;
  await loadProduct();
  await openAccounts();
  equal(asked.filter(([command]) => command === "list_accounts").map(([, args]) => args.anew), [false, true]);

  const forms = list.querySelectorAll("form");
  const answer = list.querySelectorAll("input").map((input, i) => {
    input.value = "key " + i;
    const saved = Promise.withResolvers();
    answers.save_key = saved.promise;
    forms[i].heard.submit({ preventDefault() {} });
    return () => saved.resolve(listed);
  });
  for (const each of answer) {
    each();
    await settled();
  }
  equal(made.filter((el) => el.tag === "input").map((input) => input.value), ["", ""]);
});

function equal(actual: unknown, expected: unknown) {
  if (JSON.stringify(actual) !== JSON.stringify(expected)) {
    throw new Error(`expected ${JSON.stringify(expected)}; got ${JSON.stringify(actual)}`);
  }
}
