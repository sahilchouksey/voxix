// WebKitGTK (Linux) ships a default right-click menu whose "Reload" entry
// wipes the webview's in-memory store and re-runs the readiness gate. The
// packaged app has no menu that needs it; WKWebView / WebView2 honour the
// same preventDefault, so the guard is platform-uniform. Editable fields are
// exempted: their menu is the editing menu (copy/paste), never the page menu.
interface ContextMenuEventLike {
  target: unknown;
  preventDefault(): void;
}
interface ContextMenuTarget {
  addEventListener(
    type: "contextmenu",
    h: (e: ContextMenuEventLike) => void,
  ): void;
}

export const isEditableTarget = (target: unknown): boolean =>
  typeof target === "object" &&
  target !== null &&
  ((target as { isContentEditable?: boolean }).isContentEditable === true ||
    (typeof (target as { closest?: unknown }).closest === "function" &&
      (target as { closest(s: string): unknown }).closest(
        "input, textarea, [contenteditable='true']",
      ) != null));

export const installContextMenuGuard = (
  target: ContextMenuTarget,
  options: { allow?: () => boolean } = {},
): void => {
  target.addEventListener("contextmenu", (event) => {
    if (options.allow?.()) return;
    if (isEditableTarget(event.target)) return;
    event.preventDefault();
  });
};
