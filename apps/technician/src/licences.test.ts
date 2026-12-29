// @vitest-environment happy-dom
import { expect, it, vi } from "vitest";
import { licences } from "./licences";

it("shows the licences of others until there is something else to show", async () => {
  const opener = document.createElement("button");
  const close = licences(opener);
  const dialog = document.querySelector("dialog")!;
  expect(dialog.open).toBe(false);
  // With none open it does nothing.
  close();
  opener.click();
  expect(dialog.open).toBe(true);
  await vi.waitFor(() => expect(dialog.textContent).toContain("Permission is hereby granted"));
  close();
  expect(dialog.open).toBe(false);
  opener.click();
  dialog.querySelector("button")!.click();
  expect(dialog.open).toBe(false);
});
