import { readFileSync } from "node:fs"
const allowed = ["src/ui/Field.tsx"]
test("exemptions", () => {
  for (const path of allowed) expect(readFileSync(path, "utf8")).toContain("<input")
})
