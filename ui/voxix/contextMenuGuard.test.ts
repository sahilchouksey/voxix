import { describe, expect, test } from "bun:test";
import { installContextMenuGuard, isEditableTarget } from "./contextMenuGuard";

type Handler = (event: { target: unknown; preventDefault(): void }) => void;

function fakeTarget() {
  const handlers: Handler[] = [];
  const target = {
    addEventListener: (type: string, handler: Handler) => {
      if (type === "contextmenu") handlers.push(handler);
    },
  };
  return { target, handlers };
}

describe("isEditableTarget", () => {
  test("non-editable / null / primitive targets are not editable", () => {
    expect(isEditableTarget(null)).toBe(false);
    expect(isEditableTarget(undefined)).toBe(false);
    expect(isEditableTarget("input")).toBe(false);
    expect(isEditableTarget({})).toBe(false);
  });

  test("contenteditable and closest() hits are editable", () => {
    expect(isEditableTarget({ isContentEditable: true })).toBe(true);
    expect(
      isEditableTarget({
        closest: (selector: string) => (selector.includes("input") ? {} : null),
      }),
    ).toBe(true);
    expect(isEditableTarget({ closest: () => null })).toBe(false);
  });
});

describe("installContextMenuGuard", () => {
  test("registers exactly one contextmenu listener", () => {
    const { target, handlers } = fakeTarget();
    installContextMenuGuard(target);
    expect(handlers.length).toBe(1);
  });

  test("suppresses the menu on non-editable targets", () => {
    const { target, handlers } = fakeTarget();
    installContextMenuGuard(target);
    let prevented = 0;
    handlers[0]({
      target: { tagName: "DIV" },
      preventDefault: () => {
        prevented += 1;
      },
    });
    expect(prevented).toBe(1);
  });

  test("allows the menu on editable targets", () => {
    const { target, handlers } = fakeTarget();
    installContextMenuGuard(target);

    let contentEditablePrevented = 0;
    handlers[0]({
      target: { isContentEditable: true },
      preventDefault: () => {
        contentEditablePrevented += 1;
      },
    });
    expect(contentEditablePrevented).toBe(0);

    let closestPrevented = 0;
    handlers[0]({
      target: { closest: (s: string) => (s.includes("input") ? {} : null) },
      preventDefault: () => {
        closestPrevented += 1;
      },
    });
    expect(closestPrevented).toBe(0);
  });

  test("allows everything when allow() returns true", () => {
    const { target, handlers } = fakeTarget();
    installContextMenuGuard(target, { allow: () => true });
    let prevented = 0;
    handlers[0]({
      target: {},
      preventDefault: () => {
        prevented += 1;
      },
    });
    expect(prevented).toBe(0);
  });
});
