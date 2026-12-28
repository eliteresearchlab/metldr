export function buildChat(): Promise<{ inputs: number; outputs: number }>;
export function watchChat(): Promise<() => Promise<void>>;
