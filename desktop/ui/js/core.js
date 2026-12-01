import { $ } from "./dom.js";

// WebView2 disables native dialogs; use the separately injected plugin and await its result.
// Without it, nothing is confirmed.
export const confirmDialog = globalThis.__TAURI__?.dialog?.confirm ?? (() => Promise.resolve(false));

// Pin to the foot while streaming; scrolling up releases it until the reader returns.
export const transcriptEl = $("transcript");
let stickToBottom = true;
transcriptEl.addEventListener("scroll", () => {
  stickToBottom = transcriptEl.scrollHeight - transcriptEl.scrollTop - transcriptEl.clientHeight < 40;
});
export function pinTranscript() {
  if (stickToBottom) transcriptEl.scrollTop = transcriptEl.scrollHeight;
}
