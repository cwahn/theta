import fs from "fs";
import path from "path";

export interface ActorInfo {
  /** Actor name, e.g. "ChatRoom" */
  name: string;
  /** Ref class name, e.g. "ChatRoomRef" */
  refName: string;
  /** View type name, e.g. "ChatRoomView" */
  viewName: string;
  messages: { name: string; payloadType: string; returnType: string }[];
}

/**
 * Parse actor information from the wasm-pack generated `.d.ts` file.
 * Reads the metadata emitted with each actor's wasm-bindgen declarations.
 */
export function parseActors(pkgDir: string, moduleName: string): ActorInfo[] {
  const dtsPath = path.join(pkgDir, `${moduleName}.d.ts`);
  if (!fs.existsSync(dtsPath)) return [];

  const content = fs.readFileSync(dtsPath, "utf-8");
  return Array.from(content.matchAll(/^\s*\/\/ @theta-actor (\{.*\})\s*$/gm),
    (match) => JSON.parse(match[1]) as ActorInfo);
}
