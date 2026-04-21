import { formatCurrentTimestamp } from "@timestamp-copy/core";

export type ClipboardWriter = (value: string) => Promise<void>;
export type InsertInvoker = (value: string) => Promise<void>;

export type CopyRequest = {
  insertAfterCopy?: boolean;
};

export async function copyCurrentTimestamp(
  writeText: ClipboardWriter,
  now: () => Date = () => new Date(),
  request: CopyRequest = {},
  insert: InsertInvoker = async () => undefined
): Promise<string> {
  const value = formatCurrentTimestamp(now);
  await writeText(value);

  if (request.insertAfterCopy) {
    await insert(value);
  }

  return value;
}
