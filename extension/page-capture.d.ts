export function capturePage(limit: number): { url: string; text: string };
export function capturePage(find?: string | null, about?: boolean): {
  url: string;
  title: string;
  blocks: [kind: string, depth: number, text: string][];
  truncated: boolean;
  alternate: string;
  instead: string;
  ld: string[];
  micro: Record<string, unknown>[];
  graph: Record<string, string | string[]>;
  signals?: Record<string, boolean | number>;
  meta?: Record<string, string | null>;
} | { title: string; pdf: true };
