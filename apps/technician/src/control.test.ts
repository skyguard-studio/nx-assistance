import { expect, it } from "vitest";
import { budget, decodeControl } from "./control";

const bytes = (text: string) => new TextEncoder().encode(text);

it("understands what the client's PC says", () => {
  for (const [text, news] of [
    ['{"type":"screenProtected","protected":true}', { type: "notice", notice: "screenProtected", on: true }],
    ['{"type":"inputRefused","refused":false}', { type: "notice", notice: "inputRefused", on: false }],
    ['{"type":"stats","fps":30,"hardware":false,"relayed":true}', { type: "encoder", bySoftware: true }],
    ['{"type":"stats","fps":30,"hardware":true,"relayed":true}', { type: "encoder", bySoftware: false }],
    ['{"type":"end","reason":"clientFinished"}', { type: "end", reason: "clientFinished" }],
    ['{"type":"end","reason":"screenUnavailable"}', { type: "end", reason: "screenUnavailable" }],
  ] as const) {
    expect(decodeControl(bytes(text)), text).toEqual(news);
  }
});

it("ignores what is not as it should", () => {
  for (const text of [
    "", "null", "[]", "7", "not json", "{}",
    '{"type":"screenProtected"}',
    '{"type":"screenProtected","protected":1}',
    '{"type":"stats","fps":30}',
    '{"type":"stats","fps":30,"hardware":"false"}',
    '{"type":"end"}',
    '{"type":"end","reason":"toString"}',
    '{"type":"end","reason":["clientFinished"]}',
    '{"type":"cursor","x":1}',
    `{"type":"end","reason":"clientFinished","more":"${"x".repeat(16 * 1024)}"}`,
  ]) {
    expect(decodeControl(bytes(text)), text.slice(0, 50)).toBeNull();
  }
  expect(decodeControl(new Uint8Array([0xff, 0xfe]))).toBeNull();
});

it("has no time for whoever sends without end", () => {
  let now = 0;
  const hasTime = budget(() => now);
  const taken = () => Array.from({ length: 10_000 }, hasTime).filter(Boolean).length;
  expect(taken()).toBe(500);
  now = 999;
  expect(taken()).toBe(0);
  now = 1000;
  expect(taken()).toBe(500);
});
