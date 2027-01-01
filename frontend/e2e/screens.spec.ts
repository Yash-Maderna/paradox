import { test } from '@playwright/test'
import { execFileSync, spawn } from 'node:child_process'
import { appendFileSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'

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
    await page.locator('.file-name').filter({ hasText: 'cart.ts' }).click()
    await page.locator('.monaco-diff-editor').waitFor()
    await shot('1-changes-dark')
    await page.getByRole('button', { name: 'Switch to light theme' }).click()
    await shot('2-changes-light')
    await page.getByRole('button', { name: 'Switch to dark theme' }).click()
    await page.getByRole('button', { name: 'History', exact: true }).click()
    await page.getByRole('button', { name: /Merge the new menu/ }).click()
    await shot('3-history-dark')
    await page.getByRole('button', { name: 'Git workflows', exact: true }).click()
    await page.getByRole('heading', { name: 'Repository workflows' }).waitFor()
    await shot('4-workflows-dark')
    await page.close()
  } finally {
    child.kill(); await exited; rmSync(base, { recursive: true, force: true })
  }
})
