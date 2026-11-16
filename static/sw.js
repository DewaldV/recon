"use strict";
importScripts("/assets/share-store.js");

self.addEventListener("install", event => event.waitUntil(self.skipWaiting()));
self.addEventListener("activate", event => event.waitUntil(self.clients.claim()));

self.addEventListener("fetch", event => {
  const url = new URL(event.request.url);
  if (url.origin !== self.location.origin || url.pathname !== "/share-target" || event.request.method !== "POST") return;
  event.respondWith((async () => {
    let destination;
    try {
      const length = Number(event.request.headers.get("content-length"));
      if (length > 10 * 1024 * 1024 + 64 * 1024) throw new Error("large");
      const data = await event.request.formData();
      const files = data.getAll("file");
      if (files.length !== 1 || [...data.keys()].some(key => key !== "file")) throw new Error("invalid");
      const id = await self.ReconShares.add(files[0]);
      destination = `/share?id=${id}`;
    } catch (error) {
      const code = ["large", "invalid", "full"].includes(error.message) ? error.message : "storage";
      destination = `/share?error=${code}`;
    }
    return Response.redirect(new URL(destination, self.location.origin).href, 303);
  })());
});
