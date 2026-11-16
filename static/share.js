"use strict";

(async () => {
  const status = document.getElementById("share-status");
  const panel = document.getElementById("shared-file");
  const importButton = document.getElementById("share-import");
  const discardButton = document.getElementById("share-discard");
  const login = document.getElementById("share-login");
  const params = new URLSearchParams(location.search);
  const id = params.get("id");
  const errors = {
    large: "This file exceeds the 10 MiB limit. Export a smaller CSV and share it again.",
    invalid: "Share one non-empty CSV file at a time.",
    full: "Five files are already waiting. Import or discard a pending file, then share the new file again.",
    storage: "Could not save the shared file on this device. Try sharing again or upload from storage.",
  };
  function needsLogin() {
    login.href = `/login?share=${id}`;
    login.hidden = false;
    importButton.disabled = true;
    status.textContent = "Your CSV is ready. Sign in to import it; the file will stay on this device.";
  }
  try {
    const pending = await ReconShares.list();
    const list = document.getElementById("share-list");
    for (const item of pending) {
      const link = document.createElement("a");
      link.href = `/share?id=${item.id}`;
      link.textContent = item.file.name;
      const row = document.createElement("li");
      row.append(link);
      list.append(row);
    }
    document.getElementById("pending-shares").hidden = pending.length === 0;
    const item = ReconShares.validId(id) ? pending.find(item => item.id === id) : null;
    if (!item) {
      status.textContent = errors[params.get("error")] || (id
        ? "This file is no longer available on this device. It may have expired or been imported or discarded. Share it again to continue."
        : pending.length ? "Choose a shared file below." : "No shared files are waiting. Export a CSV in Virgin and choose Share → Recon.");
      return;
    }
    document.getElementById("share-filename").textContent = item.file.name;
    document.getElementById("share-size").textContent = `${Math.ceil(item.file.size / 1024)} KiB`;
    panel.hidden = false;
    discardButton.addEventListener("click", async () => {
      try { await ReconShares.remove(id); location.replace("/share"); }
      catch { status.textContent = "Could not discard the file. Please try again."; }
    });
    importButton.addEventListener("click", async () => {
      importButton.disabled = true;
      discardButton.disabled = true;
      status.textContent = "Importing CSV…";
      try {
        // Refresh the token just before upload, including after a server restart.
        const session = await fetch("/share/session", { cache: "no-store" });
        if (session.status === 401) { needsLogin(); return; }
        if (!session.ok) throw new Error("connection");
        const { csrf } = await session.json();
        const data = new FormData();
        data.append("csrf", csrf);
        data.append("file", item.file, item.file.name);
        const response = await fetch("/imports", { method: "POST", body: data });
        if (response.status === 401 || new URL(response.url).pathname === "/login") { needsLogin(); return; }
        const destination = new URL(response.url);
        if (response.ok && response.redirected && destination.origin === location.origin && destination.pathname === "/review") {
          // If cleanup fails, reimport remains safe: the server deduplicates files.
          try { await ReconShares.remove(id); } catch { /* keep recovery available */ }
          location.replace(destination.href);
          return;
        }
        const page = new DOMParser().parseFromString(await response.text(), "text/html");
        status.textContent = page.querySelector("#error-message")?.textContent || "Import did not complete. Your file is still saved; try again.";
      } catch {
        status.textContent = "Could not reach Recon. Check Tailscale and your connection, then retry. Your file is still saved.";
      } finally {
        importButton.disabled = !login.hidden;
        discardButton.disabled = false;
      }
    });
    const session = await fetch("/share/session", { cache: "no-store" });
    if (session.status === 401) needsLogin();
    else {
      if (!session.ok) throw new Error("connection");
      status.textContent = "Your CSV is ready to import.";
      importButton.disabled = false;
    }
  } catch {
    status.textContent = "Could not open sharing. Check Tailscale and browser storage, then reload. You can also upload from storage.";
  }
})();
