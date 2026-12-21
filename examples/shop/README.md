# Example: a shop

A small web app that CI checks with `waterline --scenarios`. `check.sh` plans the visits for a changed component, writes
them as a Playwright spec and runs it twice: on the app, where it passes, and on a build with a warning squeezed to one
letter a line on a tablet (`WRONG=true`), where the 640 px visit fails.
`checks/` tests the layout checks themselves on small pages.

```sh
npm ci
npx playwright install chromium   # or CHROMIUM=/path/to/chrome
./check.sh
```
