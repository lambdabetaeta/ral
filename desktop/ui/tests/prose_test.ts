/// <reference lib="deno.ns" />

/** A block to a line, for want of the vendored parser, whose types do not check. */
const lexer = (text: string) => (text.match(/[^\n]+\n*/g) ?? []).map((raw) => ({ type: "paragraph", raw }));
Object.assign(globalThis, { document: { getElementById: () => new EventTarget() }, marked: { lexer, setOptions() {} } });
const { settleAt } = await import("../js/prose.js");

Deno.test("half a line settles nothing: a number may yet be the next item of the list before it", () => {
  for (const [text, settled] of [["1. one\n\n2", 0], ["1. one\n\nso\n", 8], ["1. one\n\nso\nan", 8]] as const) {
    const at = settleAt(text);
    if (at !== settled) throw new Error(`${JSON.stringify(text)} settles ${at}, not ${settled}`);
  }
});
