"use strict";

if ("serviceWorker" in navigator) {
  navigator.serviceWorker.register("/sw.js", { scope: "/", updateViaCache: "none" })
    .then(() => navigator.serviceWorker.ready)
    .then(() => {
      const status = document.getElementById("pwa-status");
      if (status) status.textContent = "Sharing is ready. Install Recon using Chrome’s menu to add it to Android’s share options.";
    })
    .catch(() => {
      const status = document.getElementById("pwa-status");
      if (status) status.textContent = "Could not prepare sharing. Check your connection and reload Recon before installing.";
    });
} else {
  const status = document.getElementById("pwa-status");
  if (status) status.textContent = "Use Chrome on Android over HTTPS to install Recon with sharing support.";
}
