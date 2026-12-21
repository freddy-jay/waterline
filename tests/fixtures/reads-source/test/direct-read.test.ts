import { readFileSync } from "node:fs"
import { join } from "node:path"
test("no raw controls", () => {
  // readFileSync("src/ui/Other.tsx") is only a comment
  expect(readFileSync(join(__dirname, "../src/ui/Field.tsx"), "utf8")).not.toContain("onKeyDown")
})
