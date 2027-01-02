import { test, type Page } from '@playwright/test'
import { execFileSync, spawn } from 'node:child_process'
import { mkdtempSync, mkdirSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
const env = { ...process.env, GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: '/dev/null', NO_COLOR: undefined, TERM: 'xterm' } as NodeJS.ProcessEnv
for (const [name, binary] of [['now', process.env.OLD!], ['after', process.env.NEW!]]) test(name, async ({ page }) => {
  test.setTimeout(180_000)
  const root = join(mkdtempSync(join(tmpdir(), 'shot-')), 'coffee-shop'), out = process.env.SHOTS!
  mkdirSync(join(root, 'src'), { recursive: true })
  const run = (file: string, ...args: string[]) => execFileSync(file, args, { cwd: root, env, encoding: 'utf8' })
  const put = (file: string, text: string) => writeFileSync(join(root, file), text)
  run('git', 'init', '-q', '-b', 'main'); run('git', 'config', 'user.name', 'Sam'); run('git', 'config', 'user.email', 'sam@example.invalid')
  const body = (n: number) => Array.from({ length: 14 }, (_, i) => `export const step${i} = ${i === 4 ? n : i}`).join('\n') + '\n'
  for (const file of ['cart', 'menu', 'orders', 'prices', 'a-really-long-file-name-that-goes-on', 'login', 'table', 'kitchen']) put(`src/${file}.ts`, body(0))
  run('git', 'add', '-A'); execFileSync('git', ['commit', '-qm', 'Open the shop'], { cwd: root, env: { ...env, GIT_COMMITTER_DATE: new Date(Date.now() - 7_500_000).toISOString(), GIT_AUTHOR_DATE: new Date(Date.now() - 7_500_000).toISOString() } })
  put('src/cart.ts', '//> fix login\n' + body(1)); run(binary, 'loop', 'src/cart.ts')
  put('src/cart.ts', body(2)); run(binary, 'loop', 'src/cart.ts'); run(binary, 'pin', '1')
  put('src/cart.ts', '//> new total\n' + body(3)); run(binary, 'loop', 'src/cart.ts'); run(binary, 'rewind', 'src/cart.ts', '2')
  const db = new DatabaseSync(join(root, '.git/paradox/index.sqlite3'))
  for (const [id, minutes] of [[1, 96], [2, 35], [3, 10], [4, 2]]) db.prepare('UPDATE loops SET ts=ts-?*60000 WHERE id=?').run(minutes, id)
  db.close()
  const list = (p: string) => run('script', '-qec', `${p} loops src/cart.ts`, '/dev/null')
  writeFileSync(join(out, `list-${name}.txt`), list(binary))
  for (const file of ['menu', 'orders', 'prices', 'a-really-long-file-name-that-goes-on', 'login', 'table', 'kitchen']) put(`src/${file}.ts`, body(9))
  put('new.txt', 'x\n'); put('ideas.txt', 'x\n'); run('git', 'add', 'src/menu.ts')
  const child = spawn(binary, ['ui', '--no-open'], { cwd: root, env })
  const url = await new Promise<string>(done => { let text = ''; child.stdout.on('data', part => { text += part; const hit = text.match(/http:\S+token=[a-f0-9]+/); if (hit) done(hit[0]) }) })
  const shot = async (page: Page, what: string) => { await page.waitForTimeout(900); await page.screenshot({ path: join(out, `${what}-${name}.png`) }) }
  await page.setViewportSize({ width: 1280, height: 640 }); await page.goto(url)
  const top = () => page.evaluate(() => { scrollTo(0, 0); for (const part of document.querySelectorAll('.files-pane, .changes-files')) part.scrollTop = 0; (document.activeElement as HTMLElement).blur() })
  await page.getByRole('button', { name: /^Changes/ }).click(); await page.locator('.file-name').filter({ hasText: 'src/cart.ts' }).click()
  for (const saving of ['warning', 'saving']) {
    if (saving === 'saving') { run(binary, 'watch', '--background'); await page.reload(); await page.getByRole('button', { name: /^Changes/ }).click(); await page.locator('.file-name').filter({ hasText: 'src/cart.ts' }).click(); await page.waitForTimeout(3000) }
    for (const theme of ['dark', 'light']) {
      const other = page.getByRole('button', { name: `Switch to ${theme} theme` }); if (await other.count()) await other.click()
      for (const [width, height] of [[1280, 640], [900, 420], [700, 600], [390, 700], [1440, 900]]) {
        await page.setViewportSize({ width, height }); await page.getByLabel('Commit message').fill('Show the right total'); await top(); await shot(page, `${saving}-${theme}-${width}x${height}`)
      }
    }
  }
  run(binary, 'watch', '--stop'); await page.waitForTimeout(3000); await page.reload(); await page.getByRole('button', { name: /^Changes/ }).click(); await page.locator('.file-name').filter({ hasText: 'src/cart.ts' }).click(); await page.waitForTimeout(3000)
  for (const theme of ['dark', 'light']) {
    const other = page.getByRole('button', { name: `Switch to ${theme} theme` }); if (await other.count()) await other.click()
    for (const [width, height] of [[1280, 640], [900, 420], [700, 600]]) {
      await page.setViewportSize({ width, height }); await page.getByLabel('Commit message').fill('Show the right total\n\nThe total left out the last item when the cart\nwas opened twice, so the price was too low.\nIt is counted once now.\nAnd more lines.\nAnd more.'); await top(); await shot(page, `long-${theme}-${width}x${height}`)
    }
  }
  child.kill()
})
