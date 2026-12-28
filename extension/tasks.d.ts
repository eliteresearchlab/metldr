export function taskBridge(
  chat: { rune_task(id: number, event: string): void },
  ownTab?: (tab: number) => Promise<void>,
): (command: string) => void;
