"use strict";

// Shared by the page and service worker. Only pending files live here, never
// credentials or server responses. Transactions serialize simultaneous shares.
self.ReconShares = (() => {
  const lifetime = 24 * 60 * 60 * 1000;
  const maxFiles = 5;
  const maxBytes = 10 * 1024 * 1024;
  const validId = id => /^[a-f0-9]{32}$/.test(id || "");

  function open() {
    return new Promise((resolve, reject) => {
      const request = indexedDB.open("recon-shares", 1);
      request.onupgradeneeded = () => request.result.createObjectStore("files", { keyPath: "id" });
      request.onsuccess = () => resolve(request.result);
      request.onerror = () => reject(new Error("storage"));
    });
  }

  async function access(change) {
    const db = await open();
    try {
      return await new Promise((resolve, reject) => {
        const transaction = db.transaction("files", "readwrite");
        const store = transaction.objectStore("files");
        let result;
        let failure;
        transaction.oncomplete = () => resolve(result);
        transaction.onabort = () => reject(failure || new Error("storage"));
        transaction.onerror = () => { /* onabort reports the failure */ };
        const request = store.getAll();
        request.onsuccess = () => {
          const now = Date.now();
          const live = request.result.filter(item => {
            if (now - item.created < lifetime) return true;
            store.delete(item.id);
            return false;
          });
          try { result = change(store, live); }
          catch (error) { failure = error; transaction.abort(); }
        };
      });
    } finally { db.close(); }
  }

  return {
    validId,
    async add(file) {
      if (!(file instanceof File) || !file.name || file.name.length > 255 || file.size === 0) throw new Error("invalid");
      if (file.size > maxBytes) throw new Error("large");
      // MIME types vary between Android exporters; the server validates CSV contents.
      const id = [...crypto.getRandomValues(new Uint8Array(16))].map(byte => byte.toString(16).padStart(2, "0")).join("");
      return access((store, live) => {
        if (live.length >= maxFiles) throw new Error("full");
        store.add({ id, file, created: Date.now() });
        return id;
      });
    },
    list: () => access((_store, live) => live),
    remove: id => access(store => { store.delete(id); }),
  };
})();
