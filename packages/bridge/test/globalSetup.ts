import { endOrphanedHelpers } from "../src/ptyOrphans.ts";

/** Clean up this checkout's macOS helpers around tests as well as on bridge startup. */
export default async function setup() {
  await endOrphanedHelpers();
  return async () => { await endOrphanedHelpers(); };
}
