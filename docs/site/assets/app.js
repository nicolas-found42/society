document.addEventListener("DOMContentLoaded", () => {
  // 1. Copy buttons on code blocks
  document.querySelectorAll("pre").forEach((pre) => {
    const btn = document.createElement("button");
    btn.className = "copy-btn";
    btn.type = "button";
    btn.textContent = "Copy";
    btn.addEventListener("click", async () => {
      const code = pre.querySelector("code")?.textContent ?? pre.textContent;
      try {
        await navigator.clipboard.writeText(code.trim());
        btn.textContent = "Copied";
        setTimeout(() => (btn.textContent = "Copy"), 1500);
      } catch {
        btn.textContent = "Failed";
      }
    });
    pre.appendChild(btn);
  });

  // 2. Interactive Viewer Overlay & Layer Inspector
  const frames = document.querySelectorAll("[data-viewer-inspector]");
  frames.forEach((frame) => {
    const img = frame.querySelector("img[data-viewer-img]");
    const title = frame.querySelector("[data-viewer-title]");
    const desc = frame.querySelector("[data-viewer-desc]");
    const cmd = frame.querySelector("[data-viewer-cmd]");
    const tabs = frame.querySelectorAll("[data-overlay-tab]");

    tabs.forEach((tab) => {
      tab.addEventListener("click", () => {
        tabs.forEach((t) => t.classList.remove("active"));
        tab.classList.add("active");
        if (img) img.src = tab.dataset.src;
        if (img) img.alt = tab.dataset.title;
        if (title) title.textContent = tab.dataset.title;
        if (desc) desc.textContent = tab.dataset.desc;
        if (cmd) cmd.textContent = tab.dataset.cmd;
      });
    });
  });

  // 3. 200-Material Basis Explorer live filtering
  const searchInput = document.getElementById("mat-search");
  const groupSelect = document.getElementById("mat-group");
  const originSelect = document.getElementById("mat-origin");
  const countEl = document.getElementById("mat-count");
  const tbody = document.getElementById("mat-tbody");

  if (searchInput && groupSelect && originSelect && tbody) {
    const rows = Array.from(tbody.querySelectorAll("tr"));
    const applyFilter = () => {
      const q = searchInput.value.trim().toLowerCase();
      const grp = groupSelect.value;
      const orig = originSelect.value;
      let shown = 0;
      rows.forEach((tr) => {
        const text = tr.dataset.search || "";
        const rowGrp = tr.dataset.group || "";
        const rowOrig = tr.dataset.origin || "";
        const matchQ = !q || text.includes(q);
        const matchG = grp === "all" || rowGrp === grp;
        const matchO = orig === "all" || rowOrig === orig;
        const visible = matchQ && matchG && matchO;
        tr.style.display = visible ? "" : "none";
        if (visible) shown += 1;
      });
      if (countEl) {
        countEl.textContent = `Showing ${shown} of ${rows.length} materials`;
      }
    };
    searchInput.addEventListener("input", applyFilter);
    groupSelect.addEventListener("change", applyFilter);
    originSelect.addEventListener("change", applyFilter);
    applyFilter();
  }
});
