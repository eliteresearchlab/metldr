export function taskBridge(
  chat: { rune_task(id: number, event: string): void },
  background?: boolean,
): (command: string) => void;
