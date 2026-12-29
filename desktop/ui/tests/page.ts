// The page as far as its modules touch it, for tests that import this before them.

/** An element that keeps what is set and who listens; all else that is asked of it does nothing. */
// deno-lint-ignore no-explicit-any
export function element(): any {
  const heard: Record<string, (event?: unknown) => void> = {};
  const own: Record<string | symbol, unknown> = {
    value: "",
    open: false,
    heard,
    addEventListener: (type: string, call: () => void) => heard[type] = call,
    contains: () => false,
    querySelectorAll: () => [],
  };
  return new Proxy(function () {}, {
    get: (_, name) => own[name] ??= element(),
    set: (_, name, value) => (own[name] = value, true),
    apply: () => undefined,
  });
}

const html = Deno.readTextFileSync(new URL("../index.html", import.meta.url));
const elements = Array.from(html.matchAll(/ id="([^"]+)"/g), ([, id]) => Object.assign(element(), { id }));

/** What the shell was asked, the latest last. */
// deno-lint-ignore no-explicit-any
export const asked: [string, any][] = [];
/** By command; else nothing. */
export const answers: Record<string, unknown> = {};
/** Say an event to the page. */
export let say: (payload: unknown) => void;

Object.assign(globalThis, {
  document: {
    querySelectorAll: () => elements,
    createElement: element,
    querySelector: () => null,
    addEventListener() {},
  },
  Option: element,
  marked: { use() {} },
  DOMPurify: { addHook() {} },
  requestAnimationFrame() {},
  __TAURI__: {
    core: {
      invoke(command: string, args: unknown) {
        asked.push([command, args]);
        return Promise.resolve(answers[command] ?? []);
      },
      convertFileSrc: () => "",
    },
    event: {
      listen(name: string, call: (event: unknown) => void) {
        if (name === "desktop:conversation-event") say = (payload) => call({ payload });
        return Promise.resolve(() => {});
      },
    },
  },
});

// deno-lint-ignore no-explicit-any
export const $ = (await import("../js/dom.js")).$ as (id: string) => any;
