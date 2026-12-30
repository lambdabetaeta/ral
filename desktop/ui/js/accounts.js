import { $, showError, clearError, actionButton } from "./dom.js";
import { listAccounts, saveKey, forgetKey, saveEndpoint, forgetEndpoint } from "./ipc.js";
import { product } from "./product.js";
import { focusLogins, renderLogins } from "./sign-in.js";

// Keys travel one way: only their last four characters return from the backend.

const dialog = /** @type {HTMLDialogElement} */ ($("accounts"));

/** The one place for accounts, over whatever screen is showing. */
export async function openAccounts() {
  if (dialog.open) return;
  clearError("accounts-error");
  dialog.showModal();
  try {
    renderAccounts(await listAccounts());
    focusLogins();
    // Second, since a locked vault waits for the person and must hold up no sign-in.
    renderAccounts(await listAccounts(true));
  } catch (err) {
    showError("accounts-error", String(err));
  }
}

/** @param {() => Promise<import("./bindings/AccountList.ts").AccountList>} call */
async function accountCommand(call) {
  clearError("accounts-error");
  try {
    renderAccounts(await call());
    return true;
  } catch (err) {
    // Half of it may be done.
    await listAccounts().then(renderAccounts, () => {});
    showError("accounts-error", String(err));
    return false;
  }
}

/** @param {import("./bindings/AccountList.ts").AccountList} list */
function renderAccounts({ accounts, vault, protocols, unread }) {
  if (unread.length > 0) showError("accounts-error", unread.join("; "));
  renderLogins(accounts);
  $("accounts-vault").textContent = vault
    ? "Keys are stored in " + vault + " and not shown again."
    : "";
  // Accounts the product can sign in to are the sign-in rows above; every other is listed here.
  const listed = accounts.filter((account) =>
    !product.logins.some((service) => service.id === account.login));
  const list = $("accounts-list");
  // The inputs move into the new rows, and a moved element loses the keyboard.
  const focused = /** @type {HTMLElement | null} */ (document.activeElement);
  list.replaceChildren(...listed.map(accountRow));
  if (list.contains(focused)) focused?.focus();

  const select = /** @type {HTMLSelectElement} */ ($("add-protocol"));
  const chosen = select.value;
  select.replaceChildren();
  for (const protocol of protocols) {
    const option = document.createElement("option");
    option.value = protocol;
    option.textContent = protocol;
    select.appendChild(option);
  }
  if (protocols.includes(chosen)) select.value = chosen;
}

function accountRow(account, i) {
  const row = document.createElement("div");
  row.className = "account";

  const head = document.createElement("div");
  head.className = "account-head";
  const name = document.createElement("h4");
  name.className = "account-name";
  name.textContent = account.label;
  const address = document.createElement("span");
  address.className = "account-address";
  address.textContent = address.title = account.endpoint;
  const state = document.createElement("span");
  state.className = "account-state";
  state.textContent = keyState(account);
  head.append(name, address, state);
  row.appendChild(head);

  for (const line of accountNotes(account)) {
    const note = document.createElement("p");
    note.className = "account-note";
    note.textContent = line;
    row.appendChild(note);
  }

  if (account.source !== "signed_in") {
    row.appendChild(keyForm(account, i));
  }
  if (account.withdrawable) {
    const actions = document.createElement("div");
    actions.className = "row-actions";
    actions.appendChild(actionButton("Remove", "btn-mini", () =>
      accountCommand(() => forgetEndpoint(account.id))));
    row.appendChild(actions);
  }
  return row;
}

function keyState(account) {
  if (account.source === "signed_in") return "Signed in";
  if (account.source === "keyless") return "No key";
  return account.hint ? "•••• " + account.hint : "No key yet";
}

function accountNotes(account) {
  const notes = [];
  if (account.protocol) notes.push("API: " + account.protocol);
  switch (account.source) {
    case "signed_in":
      notes.push("This account is managed by exarch. To sign in again, run exarch login "
        + account.login + " in a terminal.");
      break;
    case "environment":
      notes.push(account.environment_note);
      break;
    case "none":
      notes.push("Add a key to use this service.");
      break;
  }
  return notes;
}

// Key inputs start empty and are emptied on save, leaving no saved secret in the window.
function keyForm(account, i) {
  const form = document.createElement("form");
  form.className = "account-form";
  const inputId = "account-key-" + i;

  const label = document.createElement("label");
  label.className = "field-label";
  label.htmlFor = inputId;
  label.textContent = account.source === "vault"
    ? "Replace the saved key for " + account.label
    : account.source === "environment"
    ? "Fallback key for " + account.label
    : "Key for " + account.label;

  // What is typed for one address is never another's.
  const name = account.id + " " + account.endpoint;
  // One input for each, so that a save clears the one on show.
  const input = Array.from($("accounts-list").querySelectorAll("input")).find((kept) => kept.name === name)
    ?? document.createElement("input");
  input.type = "password";
  input.id = inputId;
  input.name = name;
  input.className = "text-input";
  input.autocomplete = "off";
  input.spellcheck = false;
  input.placeholder = "Paste the key here";

  const actions = document.createElement("div");
  actions.className = "row-actions";
  const save = document.createElement("button");
  save.type = "submit";
  save.className = "btn-mini keep";
  save.textContent = "Save";
  actions.appendChild(save);
  if (account.source === "vault" || account.shadowed) {
    actions.appendChild(actionButton("Forget", "btn-mini", () =>
      accountCommand(() => forgetKey(account.id))));
  }

  form.append(label, input, actions);
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    save.disabled = true;
    // The list is drawn anew around its inputs, which keep what is typed.
    await accountCommand(async () => {
      const list = await saveKey(account.id, account.endpoint, input.value);
      input.value = "";
      return list;
    });
  });
  return form;
}

$("add-service").addEventListener("submit", async (event) => {
  event.preventDefault();
  /** @type {HTMLButtonElement} */ ($("add-save")).disabled = true;
  const added = await accountCommand(() => saveEndpoint({
    name: /** @type {HTMLInputElement} */ ($("add-name")).value,
    endpoint: /** @type {HTMLInputElement} */ ($("add-address")).value,
    protocol: /** @type {HTMLSelectElement} */ ($("add-protocol")).value,
    key: /** @type {HTMLInputElement} */ ($("add-key")).value,
  }));
  /** @type {HTMLButtonElement} */ ($("add-save")).disabled = false;
  if (added) {
    for (const id of ["add-name", "add-address", "add-key"]) {
      /** @type {HTMLInputElement} */ ($(id)).value = "";
    }
  }
});

$("open-accounts").addEventListener("click", openAccounts);
$("accounts-done").addEventListener("click", () => dialog.close());
