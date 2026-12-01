"use strict";

const bootstrapStatus = document.getElementById("bootstrap-status");
if (bootstrapStatus) {
  const token = location.hash.slice(1);
  history.replaceState(null, "", "/start");
  if (!/^[a-f0-9]{64}$/.test(token)) {
    bootstrapStatus.textContent = "Open the private startup link printed by the running Recon process.";
  } else {
    fetch("/session", {
      method: "POST",
      headers: { "Content-Type": "application/x-www-form-urlencoded" },
      body: new URLSearchParams({ token }),
      credentials: "same-origin",
      cache: "no-store",
    }).then(response => {
      if (!response.ok) throw new Error("Session rejected");
      location.replace("/");
    }).catch(() => {
      bootstrapStatus.textContent = "Could not open a session. Use the startup link from the current app process.";
    });
  }
}

document.addEventListener("htmx:responseError", event => {
  const banner = document.getElementById("request-error");
  if (!banner) return;
  banner.textContent = event.detail.xhr.status === 409
    ? "This decision changed in another tab. Reload before editing again."
    : new DOMParser().parseFromString(event.detail.xhr.responseText, "text/html").querySelector("#error-message")?.textContent || "Could not save this change. Reload and sign in again if your session expired.";
  banner.hidden = false;
});
document.addEventListener("htmx:afterRequest", event => {
  if (event.detail.successful) {
    const banner = document.getElementById("request-error");
    if (banner) banner.hidden = true;
  }
});

function updateSelection() {
  const boxes = [...document.querySelectorAll('input[form="bulk"]')];
  const count = boxes.filter(box => box.checked).length;
  const label = document.getElementById("selection-count");
  if (label) label.textContent = `${count} selected`;
  const all = document.getElementById("select-page");
  if (all) { all.checked = count > 0 && count === boxes.length; all.indeterminate = count > 0 && count < boxes.length; }
  document.querySelectorAll("[data-selection-action]").forEach(button => { button.disabled = count === 0; });
}
document.addEventListener("change", event => {
  if (event.target.id === "select-page") {
    document.querySelectorAll('input[form="bulk"]').forEach(box => { box.checked = event.target.checked; });
  }
  updateSelection();
});
document.addEventListener("htmx:afterSwap", updateSelection);
updateSelection();
// Merchants: show category fields for a new merchant, or the merchant list for an alias.
const merchantKinds = document.querySelectorAll("[data-merchant-kind]");
function updateMerchantKind() {
  const alias = document.querySelector("[data-merchant-kind]:checked")?.value === "alias";
  document.getElementById("new-merchant").hidden = alias;
  document.getElementById("alias-merchant").hidden = !alias;
  document.querySelector("#alias-merchant select").required = alias;
}
if (merchantKinds.length) {
  merchantKinds.forEach(input => input.addEventListener("change", updateMerchantKind));
  updateMerchantKind();
}
// Merchants table: Edit swaps a row's text for its fields, Cancel restores it.
function editRow(row, editing) {
  row.querySelectorAll("[data-view]").forEach(node => { node.hidden = editing; });
  row.querySelectorAll("[data-edit], [data-cancel]").forEach(node => { node.hidden = !editing; });
  if (editing) {
    // Rule rows carry only their own merchant; copy the full list from the add form.
    row.querySelectorAll("[data-merchant-select]").forEach(select => {
      const current = select.value;
      const source = document.getElementById("rule-merchant");
      if (source && select.options.length === 1) {
        select.replaceChildren(...[...source.options].filter(o => o.value).map(o => new Option(o.text, o.value, o.value === current, o.value === current)));
        if (select.value !== current) select.prepend(new Option(current, current, true, true));
      }
    });
  } else {
    row.querySelectorAll("input[data-edit]").forEach(input => { input.value = input.defaultValue; });
    row.querySelectorAll("select[data-edit]").forEach(select => {
      [...select.options].forEach(option => { option.selected = option.defaultSelected; });
    });
  }
}
document.addEventListener("click", event => {
  const start = event.target.closest("[data-start-edit]");
  const cancel = event.target.closest("[data-cancel]");
  if (start) {
    event.preventDefault();
    const row = start.closest("[data-edit-row]");
    editRow(row, true);
    row.querySelector("input[data-edit], select[data-edit]").focus();
  } else if (cancel) {
    editRow(cancel.closest("[data-edit-row]"), false);
  }
});
document.addEventListener("click", event => { if (event.target.closest("[data-back]")) history.back(); });
document.addEventListener("formdata", event => {
  // The FormData already contains the submission; don't retain credentials in form history.
  event.target.querySelectorAll('input[name="token"]').forEach(input => { input.value = ""; });
});
