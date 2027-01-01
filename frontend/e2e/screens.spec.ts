import { test } from '@playwright/test'
import { execFileSync, spawn } from 'node:child_process'
import { appendFileSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { DatabaseSync } from 'node:sqlite'

const binary = resolve(process.env.PARADOX_BIN ?? 'paradox')

test('pictures of the current pages', async ({ browser }) => {
  const base = mkdtempSync(join(tmpdir(), 'paradox-screens-'))
  const root = join(base, 'coffee-shop')
  mkdirSync(join(root, 'src'), { recursive: true })
  const env = { ...process.env, GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: join(base, 'none') }
  let clock = Date.now() - 6 * 3_600_000
  const git = (...args: string[]) => {
    clock += 60_000
    const date = new Date(clock).toISOString()
    return execFileSync('git', args, { cwd: root, env: { ...env, GIT_AUTHOR_DATE: date, GIT_COMMITTER_DATE: date }, encoding: 'utf8' })
  }
  const put = (path: string, text: string) => writeFileSync(join(root, path), text)
  const commit = (message: string) => { clock += 1_200_000; git('add', '-A'); git('commit', '-qm', message) }
  const cart = (rate: string, note: string) => `import { menu } from './menu'\n\nexport function total(items: string[]) {\n  const sum = items.reduce((all, name) => all + menu[name], 0)\n  return sum * ${rate}\n}\n\nexport function label(items: string[]) {\n  return \`\${items.length} ${note}\`\n}\n`
  git('init', '-q', '--initial-branch=main')
  for (const [key, value] of [['user.name', 'Sample User'], ['user.email', 'sample@example.invalid'], ['commit.gpgsign', 'false'], ['core.hooksPath', '.git/no-hooks']]) git('config', key, value)
  put('README.md', '# Coffee shop\n'); put('src/menu.ts', 'export const menu: Record<string, number> = { latte: 4, tea: 3 }\n'); commit('Start the coffee shop')
  put('src/cart.ts', cart('1', 'items')); commit('Add the cart')
  git('switch', '-qc', 'new-menu')
  put('src/menu.ts', 'export const menu: Record<string, number> = { latte: 4, tea: 3, mocha: 5 }\n'); commit('Add mocha to the menu')
  git('switch', '-q', 'main')
  put('src/page.css', 'body { font-family: sans-serif; }\n'); commit('Style the page')
  git('merge', '-q', '--no-ff', '-m', 'Merge the new menu', 'new-menu')
  git('tag', 'v0.1')
  put('src/page.css', 'body { font-family: sans-serif; margin: 2rem; }\n'); commit('Give the page some room')
  put('src/cart.ts', cart('1.08', 'drinks in your cart'))
  put('src/page.css', 'body { font-family: sans-serif; margin: 3rem; }\n'); git('add', 'src/page.css')
  put('src/checkout.ts', "export const pay = () => 'paid'\n")
  appendFileSync(join(root, 'README.md'), '\nOpen from 8 to 6.\n')

  const save = (path: string, text: string, minutesAgo: number) => {
    put(path, text); execFileSync(binary, ['loop', path], { cwd: root, env })
    const db = new DatabaseSync(join(root, '.git/paradox/index.sqlite3'))
    db.prepare('UPDATE loops SET ts = ? WHERE id = (SELECT MAX(id) FROM loops)').run(Date.now() - minutesAgo * 60_000); db.close()
  }
  put('src/cart.ts', cart('1', 'items')); put('src/page.css', 'body { margin: 2rem; }\n')
  save('src/menu.ts', 'export const menu: Record<string, number> = { latte: 4, tea: 3, mocha: 5, juice: 3 }\n', 55)
  save('src/page.css', 'body { margin: 3rem; }\n', 44)
  save('src/cart.ts', cart('1', 'things'), 33)
  save('src/cart.ts', cart('1.05', 'things'), 29)
  save('src/cart.ts', '//> add label\n' + cart('1.05', 'drinks'), 26)
  save('src/cart.ts', '//> total is right\n' + cart('1.08', 'drinks'), 18)
  save('src/cart.ts', cart('1.08', 'drinks').replace('items.reduce((all, name) => all + menu[name], 0)', 'items.length'), 13)
  save('src/cart.ts', cart('1', 'drinks').replace('items.reduce((all, name) => all + menu[name], 0)', 'items.length'), 2)

  const child = spawn(resolve(process.env.PARADOX_BIN!), ['ui', '--no-open'], { cwd: root, env, stdio: ['ignore', 'pipe', 'inherit'] })
  const exited = new Promise(done => child.once('exit', done))
  try {
    const url = await new Promise<string>((done, fail) => {
      let output = ''
      const timer = setTimeout(() => fail(new Error('UI did not start')), 20_000)
      child.stdout.on('data', chunk => { output += String(chunk); const match = output.match(/http:\/\/127\.0\.0\.1:\d+\/\?token=[a-f0-9]+/); if (match) { clearTimeout(timer); done(match[0]) } })
    })
    const page = await browser.newPage({ viewport: { width: 1440, height: 900 }, colorScheme: 'dark' })
    const shot = async (name: string) => { await page.waitForTimeout(900); await page.screenshot({ path: `../screens/${name}.png` }) }
    await page.goto(url)
    await page.getByText('Not protected').waitFor()
    await shot('1-not-protected')
    await page.getByRole('button', { name: 'Fix it', exact: true }).click()
    await page.getByText('You’re protected').waitFor({ timeout: 20_000 })
    await page.locator('.version-file').filter({ hasText: 'cart.ts' }).click()
    await page.getByRole('group', { name: 'Timeline' }).getByRole('button', { name: /total is right/ }).click()
    await page.locator('.monaco-diff-editor').waitFor()
    await shot('2-go-back')
    await page.getByRole('button', { name: 'Switch to light theme' }).click()
    await shot('3-go-back-light')
    await page.getByRole('button', { name: 'Switch to dark theme' }).click()
    await page.locator('.version-actions .primary').click()
    await shot('4-question')
    await page.getByRole('dialog').getByRole('button', { name: /^Go back to/ }).click()
    await page.getByText(/is back to/).waitFor()
    await shot('5-went-back')
    await page.getByRole('button', { name: /^Changes/ }).click()
    await page.locator('.file-name').first().click()
    await page.locator('.monaco-diff-editor').waitFor()
    await shot('6-changes')
    await page.close()
  } finally {
    execFileSync(binary, ['watch', '--stop'], { cwd: root, env }); child.kill(); await exited; await new Promise(done => setTimeout(done, 1500)); rmSync(base, { recursive: true, force: true })
  }
})
