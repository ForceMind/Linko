import { setupPlatformDownloads, validInstallerRelease } from './download-platform.js';

(() => {
  "use strict";

  const menu = document.querySelector(".mobile-menu");
  if (menu) {
    menu.addEventListener("click", (event) => {
      if (event.target instanceof Element && event.target.closest("nav a")) {
        menu.open = false;
      }
    });
    document.addEventListener("keydown", (event) => {
      if (event.key === "Escape" && menu.open) {
        menu.open = false;
        menu.querySelector("summary")?.focus();
      }
    });
    document.addEventListener("pointerdown", (event) => {
      if (menu.open && event.target instanceof Node && !menu.contains(event.target)) {
        menu.open = false;
      }
    });
  }

  async function readRelease() {
    if (!/^https?:$/.test(window.location.protocol)) return;
    const controller = new AbortController();
    const timeout = window.setTimeout(() => controller.abort(), 6000);
    try {
      const response = await fetch("./release.json", {
        cache: "no-cache",
        credentials: "omit",
        signal: controller.signal,
      });
      if (!response.ok) return;
      const release = await response.json();
      if (!validInstallerRelease(release) ||
          release.version !== document.querySelector("[data-release-version]")?.textContent) return;
      release.downloads.forEach((download) => {
        const card = document.querySelector(`[data-platform="${download.platform}"]`);
        const link = card?.querySelector("[data-download-link]");
        if (!link || link.getAttribute("href") !== download.url) return;
        const box = card?.querySelector("[data-checksum-box]");
        const checksum = card?.querySelector("[data-checksum]");
        if (box && checksum) {
          checksum.textContent = download.sha256;
          box.hidden = false;
        }
      });
    } catch {
      // The static release links are available when the metadata request fails.
    } finally {
      window.clearTimeout(timeout);
    }
  }

  setupPlatformDownloads(document, window, navigator);
  readRelease();
})();
