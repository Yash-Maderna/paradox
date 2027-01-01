import { test, expect, type Page } from '@playwright/test'
import AxeBuilder from '@axe-core/playwright'
import { execFileSync, spawn } from 'node:child_process'
import { mkdtempSync, writeFileSync, mkdirSync, appendFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
const binary = resolve(process.env.PARADOX_BIN!)
const shots = resolve('../screens'); mkdirSync(shots, { recursive: true })
const say = (text: string) => { console.log('SURVEY ' + text); appendFileSync(join(shots, 'notes.txt'), text + '\n') }
test.setTimeout(600_000)
test.use({ actionTimeout: 8000 })
async function project(empty = false) {
  const root = mkdtempSync(join(tmpdir(), 'coffee-shop-'))
  const env = { ...process.env, GIT_CONFIG_GLOBAL: join(root, 'none') }
  const run = (file: string, ...args: string[]) => { try { return execFileSync(file, args, { cwd: root, env, encoding: 'utf8' }) } catch (error) { return String(error) } }
  const git = (...args: string[]) => run('git', ...args)
  git('init', '-q', '--initial-branch=main'); git('config', 'user.name', 'Sam'); git('config', 'user.email', 'sam@example.invalid')
  const write = (name: string, text: string) => writeFileSync(join(root, name), text)
  if (!empty) {
    mkdirSync(join(root, 'src'))
    const long = 'src/a-really-long-file-name-that-somebody-chose-for-a-component-in-a-deep-folder.tsx'
    write('src/cart.ts', 'export const total = 1\n'); write('src/menu.ts', 'menu\n'); write(long, 'x\n'); write('both.ts', 'base\n'); write('logo.png', '\0\0')
    git('add', '.'); git('commit', '-qm', 'First version of the shop')
    run(binary, 'init'); 
    for (let i = 0; i < 9; i++) { write('src/cart.ts', `//> step ${i} with a rather long description of it\nexport const total = ${i}\n` + 'line\n'.repeat(i)); run(binary, 'loop', 'src/cart.ts') }
    write(long, 'y\n'); run(binary, 'loop', long)
    git('tag', 'v0.1'); git('checkout', '-qb', 'new-menu'); write('both.ts', 'theirs\n'); git('commit', '-qm', 'Theirs', 'both.ts'); git('checkout', '-q', 'main'); write('both.ts', 'ours\n'); git('commit', '-qm', 'Ours with a long subject line that goes on and on to see what happens with it', 'both.ts')
    git('remote', 'add', 'origin', 'https://sam:example-password@example.com/shop.git')
    write('src/menu.ts', 'menu 2\n'); git('add', 'src/menu.ts'); write('new.txt', 'new\n'); write('src/menu.ts', 'menu 3\n')
  }
  const child = spawn(binary, ['ui', '--no-open'], { cwd: root, env })
  const url = await new Promise<string>(done => { let out = ''; child.stdout.on('data', chunk => { out += chunk; const m = out.match(/http:\/\/127\.0\.0\.1:\d+\/\?token=[a-f0-9]+/); if (m) done(m[0]) }) })
  return { root, git, write, run, url, child }
}
async function look(page: Page, name: string, axe = false) {
  await page.waitForTimeout(350)
  await page.screenshot({ path: join(shots, `${name}.png`) })
  const bad = await page.evaluate(() => {
    const found: string[] = []
    const wide = document.documentElement.scrollWidth - innerWidth
    if (wide > 1) found.push(`page ${wide}px too wide`)
    for (const e of document.querySelectorAll<HTMLElement>('button,input,select,h1,h2,h3,p,strong,label,a,textarea')) {
      if (e.closest('.monaco-diff-editor,.monaco-editor') || !e.checkVisibility()) continue
      const b = e.getBoundingClientRect(); if (!b.width) continue
      let scrolls = false; for (let p = e.parentElement; p; p = p.parentElement) { const s = getComputedStyle(p); if (/auto|scroll/.test(s.overflowX + s.overflowY)) scrolls = true }
      const what = `${e.tagName.toLowerCase()} "${(e.textContent || e.getAttribute('aria-label') || '').slice(0, 40)}"`
      if (!scrolls && (b.right > innerWidth + 1 || b.bottom > innerHeight + 1 || b.left < -1 || b.top < -1)) found.push(`off screen: ${what}`)
      if (e.tagName === 'BUTTON' && e.scrollWidth > e.clientWidth + 2) found.push(`text cut: ${what}`)
      if (e.tagName === 'BUTTON' && b.height > 60 && !e.closest('.timeline,.version-file,.graph-scroll')) found.push(`very tall: ${what}`)
    }
    return [...new Set(found)].slice(0, 25)
  })
  for (const line of bad) say(`${name}: ${line}`)
  if (axe) { const result = await new AxeBuilder({ page }).exclude('.monaco-diff-editor').withTags(['wcag2a', 'wcag2aa', 'wcag21aa']).analyze(); for (const v of result.violations) say(`${name}: axe ${v.impact} ${v.id}: ${v.nodes.slice(0, 5).map(n => `${n.target} ${(n.any[0]?.message ?? '').slice(0, 150)}`).join(' | ')}`) }
}
const go = (page: Page, name: RegExp) => page.getByRole('navigation', { name: 'Workspace' }).getByRole('button', { name }).click()
async function reachable(page: Page, tag: string) { for (const b of await page.getByRole('navigation', { name: 'Workspace' }).getByRole('button').all()) { const box = (await b.boundingBox())!; const w = page.viewportSize()!.width; if (box.x < 0 || box.x + box.width > w + 1) say(`${tag}: out of reach ${await b.textContent()}`) } }
async function tour(page: Page, tag: string, axe: boolean) {
  await reachable(page, tag); await go(page, /Go back/); await page.getByRole('button', { name: /src\/cart.ts/ }).click().catch(() => say(tag + ' no cart')); await page.waitForTimeout(1500); await look(page, `${tag}-1-goback`, axe)
  await go(page, /Changes/); await look(page, `${tag}-2-changes`, axe); await page.locator('.file-name').filter({ hasText: 'menu.ts' }).first().click(); await page.waitForTimeout(1200); await page.getByText('Select hunks or lines').click().catch(() => say('no select')); await look(page, `${tag}-3-diff`, axe)
  await go(page, /History/); await page.waitForTimeout(600); await page.locator('.graph-row').first().click(); await page.waitForTimeout(900); await look(page, `${tag}-4-history`, axe)
  await go(page, /More/); for (const [i, part] of ['Branches', 'Remotes', 'Stash', 'File history & conflicts'].entries()) { await page.getByRole('button', { name: part, exact: true }).click(); await look(page, `${tag}-5-more-${i}`, axe) }
}
test('survey', async ({ browser }) => {
  const p = await project()
  const context = await browser.newContext({ viewport: { width: 1280, height: 800 } }); const page = await context.newPage(); page.setDefaultTimeout(8000)
  page.on('pageerror', e => say('page error ' + e.message)); page.on('console', m => { if (m.type() === 'error') say('console ' + m.text()) })
  await page.goto(p.url); await page.waitForTimeout(1500); await look(page, '0-first', true)
  await page.getByRole('button', { name: 'Fix it' }).click().catch(() => say('no fix it button')); await page.waitForTimeout(2500)
  for (const [tag, w, h] of [['wide', 1280, 800], ['laptop', 1024, 640], ['zoom200', 640, 400], ['phone', 375, 750]] as const) for (const theme of tag === 'wide' ? ['dark', 'light'] : ['dark']) {
    await page.setViewportSize({ width: w, height: h })
    const other = page.getByRole('button', { name: `Switch to ${theme} theme` }); if (await other.count()) await other.click()
    await tour(page, `${tag}-${theme}`, w === 1280)
  }
  await page.setViewportSize({ width: 1280, height: 800 })
  // proposals for the owner
  await go(page, /Changes/); await page.locator('.file-name').filter({ hasText: 'cart.ts' }).first().click(); await page.waitForTimeout(1200); await look(page, 'idea-changes-now')
  let style = await page.addStyleTag({ content: '.commit-form{position:sticky;bottom:0;background:var(--bg);border-top:1px solid var(--line);padding-top:16px} .commit-form textarea{min-height:52px;height:52px}' }); await look(page, 'idea-changes-after'); await style.evaluate(e => (e as HTMLElement).remove())
  await go(page, /Go back/); await page.waitForTimeout(1200); await look(page, 'idea-text-now')
  style = await page.addStyleTag({ content: 'html{zoom:1.15} .workspace{height:calc(100dvh / 1.15);min-height:0}' }); await page.waitForTimeout(600); await look(page, 'idea-text-after'); await style.evaluate(e => (e as HTMLElement).remove())
  // keyboard
  await go(page, /Go back/); await page.evaluate(() => (document.activeElement as HTMLElement)?.blur())
  for (let i = 0; i < 45; i++) { await page.keyboard.press('Tab'); const at = await page.evaluate(() => { const e = document.activeElement as HTMLElement; const b = e.getBoundingClientRect(); const s = getComputedStyle(e); return `${e.tagName} ${(e.getAttribute('aria-label') || e.textContent || '').replace(/\s+/g, ' ').slice(0, 40)} outline=${s.outlineStyle} ${s.outlineWidth} shown=${b.top >= 0 && b.bottom <= innerHeight && b.left >= 0 && b.right <= innerWidth}` }); say(`tab ${i}: ${at}`) }
  // going back and its question
  await page.getByRole('button', { name: /src\/cart.ts/ }).click(); await page.waitForTimeout(800)
  await page.getByRole('group', { name: 'Timeline' }).getByRole('button').nth(3).click(); await page.waitForTimeout(800)
  await page.getByRole('button', { name: /^Go back to/ }).click(); await look(page, 'ask-goback', true); await page.keyboard.press('Escape'); say('dialog after Escape: ' + await page.locator('dialog[open]').count())
  await page.getByRole('button', { name: /^Go back to/ }).click(); await page.locator('dialog[open]').getByRole('button', { name: /^Go back to/ }).click(); await page.waitForTimeout(1500); await look(page, 'went-back')
  // every action and its words
  await go(page, /More/)
  await page.getByRole('button', { name: 'Branches', exact: true }).click()
  const row = page.locator('.workflow-list > div').filter({ hasText: 'new-menu' })
  await row.getByRole('button', { name: 'Delete…' }).click(); await page.waitForTimeout(700); await look(page, 'ask-delete', true); await page.getByRole('button', { name: 'Cancel' }).last().click()
  await row.getByRole('button', { name: 'Switch' }).click(); await page.waitForTimeout(1500); await look(page, 'after-switch'); say('alerts: ' + (await page.getByRole('alert').allTextContents()).join(' | ')); await page.getByRole('button', { name: 'Cancel' }).last().click().catch(() => {})
  await row.getByRole('button', { name: 'Merge' }).click(); await page.waitForTimeout(1500); await look(page, 'after-merge'); say('alerts: ' + (await page.getByRole('alert').allTextContents()).join(' | ')); if (await page.locator('dialog[open]').count()) { await page.getByRole('button', { name: 'Confirm operation' }).click(); await page.waitForTimeout(2500); await look(page, 'after-merge-2'); say('alerts: ' + (await page.getByRole('alert').allTextContents()).join(' | ')) }
  say('git status: ' + p.git('status', '--short').replaceAll('\n', ' ; '))
  await page.getByRole('button', { name: 'File history & conflicts' }).click(); await page.getByLabel(/file path/).fill('both.ts'); await page.getByRole('button', { name: 'Resolve conflict' }).click(); await page.waitForTimeout(1000); await look(page, 'conflict', true)
  await page.getByRole('button', { name: 'File Git history' }).click(); await page.waitForTimeout(700); await look(page, 'file-history'); await page.getByRole('button', { name: 'Blame' }).click(); await page.waitForTimeout(700); await look(page, 'blame')
  await page.getByLabel(/file path/).fill('nothing.ts'); await page.getByRole('button', { name: 'Blame' }).click(); await page.waitForTimeout(700); await look(page, 'no-such-file'); say('alerts: ' + (await page.getByRole('alert').allTextContents()).join(' | '))
  await page.getByRole('button', { name: 'Remotes', exact: true }).click(); await page.getByRole('button', { name: 'Fetch', exact: true }).click(); await page.waitForTimeout(4000); await look(page, 'fetch-fails'); say('alerts: ' + (await page.getByRole('alert').allTextContents()).join(' | '))
  await page.getByRole('button', { name: 'Stash', exact: true }).click(); await page.getByRole('button', { name: 'Create stash…' }).click(); await page.waitForTimeout(1500); await look(page, 'stash'); say('alerts: ' + (await page.getByRole('alert').allTextContents()).join(' | '))
  p.child.kill(); await page.waitForTimeout(12000); await look(page, 'program-gone')
  await context.close()
})
test('empty project', async ({ page }) => {
  const p = await project(true)
  await page.goto(p.url); await page.waitForTimeout(1500); await look(page, 'empty-1', true); await go(page, /Changes/); await look(page, 'empty-2'); await go(page, /History/); await look(page, 'empty-3'); await go(page, /More/); await page.waitForTimeout(800); await look(page, 'empty-4')
  await page.context().clearCookies(); await page.goto(new URL(p.url).origin + '/?token=00'); await page.waitForTimeout(800); await look(page, 'bad-link'); say('bad link: ' + (await page.locator('body').innerText()).slice(0, 300))
  p.child.kill(); expect(1).toBe(1)
})
