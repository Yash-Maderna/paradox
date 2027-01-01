import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { GoBack } from '../GoBack'
import { buildTimeline, defaultVersion, protectionText } from '../timeline'
import type { FileVersions, LoopOverview, LoopsApi } from '../types'

vi.mock('../MonacoDiff', () => ({ default: ({ diff }: { diff: { old_text: string } }) => <pre>{diff.old_text}</pre> }))
afterEach(cleanup)
const minute = 60_000
const start = Date.now() - 60 * minute
const history: FileVersions = {
  path: 'src/cart.ts', total: 3, committed: true, commands: [],
  versions: [
    { id: 3, time: start + 30 * minute, message: '+4 -6', kind: 'save', pinned: false, deleted: false, current: true },
    { id: 2, time: start + 20 * minute, message: 'total is right', kind: 'save', pinned: false, deleted: false, current: false },
    { id: 1, time: start, message: 'before rewind', kind: 'safety', pinned: true, deleted: false, current: false },
  ],
  commits: [{ sha: 'b', time: start + 10 * minute, subject: 'Add the cart' }, { sha: 'a', time: start + 5 * minute, subject: 'Start' }, { sha: '0', time: start - minute, subject: 'Too old' }],
}
const overview: LoopOverview = { protection: { state: 'hooks', missed: 0, uncovered: 0, last_saved: start + 30 * minute, today: 3 }, files: [{ path: 'src/cart.ts', versions: 3, last_saved: start + 30 * minute }, { path: 'src/menu.ts', versions: 1, last_saved: start }], commands: [] }
function fixture(value: LoopOverview | null = overview) {
  const api: LoopsApi = {
    overview: vi.fn(), protect: vi.fn(),
    versions: vi.fn().mockResolvedValue(history),
    compare: vi.fn(async (path: string, left: string) => ({ path, old_text: `text of ${left}`, new_text: 'now', old_present: true, new_present: true, binary: false, identical: left === '3', commands: [] })),
    rewind: vi.fn().mockResolvedValue({ path: 'src/cart.ts', undo: 9, commands: [] }),
    keep: vi.fn().mockResolvedValue({ changed: true, commands: [] }),
  }
  const report = vi.fn(); const onChanged = vi.fn()
  const page = (next: LoopOverview | null) => <GoBack api={api} overview={next} busy={false} theme="dark" onBusy={vi.fn()} onChanged={onChanged} report={report} />
  const { rerender } = render(page(value))
  return { api, report, onChanged, user: userEvent.setup(), update: (next: LoopOverview) => rerender(page(next)) }
}

describe('Timeline', () => {
  it('runs oldest first, makes the last commit a place to go back to and marks older ones', () => {
    expect(buildTimeline(history).map(item => item.key)).toEqual(['1', 'a', 'HEAD', '2', '3'])
  })
  it('tells versions of the same minute apart', () => {
    const second = (id: number, at: number) => ({ ...history.versions[0], id, time: new Date(2026, 0, 5, 9, 30, at).getTime() })
    const names = buildTimeline({ ...history, commits: [], versions: [second(2, 40), second(1, 10)] }).map(item => item.type === 'point' ? item.when : '')
    expect(new Set(names).size).toBe(2)
  })
  it('starts on the newest version that differs from the file now', () => {
    expect(defaultVersion(history)).toBe('2')
    expect(defaultVersion({ ...history, versions: [history.versions[0]] })).toBe('HEAD')
    expect(defaultVersion({ ...history, versions: [], committed: false })).toBeNull()
  })
})

describe('Go back', () => {
  it('asks first, goes back to the exact version and offers a working undo', async () => {
    const { api, user, onChanged } = fixture()
    expect(await screen.findByText('text of 2')).toBeVisible()
    await user.click(screen.getByRole('button', { name: /^Go back to/ }))
    expect(api.rewind).not.toHaveBeenCalled()
    await user.click(within(screen.getByRole('dialog')).getByRole('button', { name: /^Go back to/ }))
    expect(api.rewind).toHaveBeenCalledWith('src/cart.ts', '2')
    expect(await screen.findByRole('status')).toHaveTextContent('src/cart.ts is back to')
    expect(onChanged).toHaveBeenCalled()
    await user.click(screen.getByRole('button', { name: 'Undo' }))
    expect(api.rewind).toHaveBeenLastCalledWith('src/cart.ts', '9')
  })
  it('keeps the shown file and the asked version while other saves arrive', async () => {
    const { api, user, update } = fixture()
    await screen.findByText('text of 2')
    await user.click(screen.getByRole('button', { name: /^Go back to/ }))
    vi.mocked(api.versions).mockResolvedValue({ ...history, total: 4, versions: [{ ...history.versions[0], id: 4, time: start + 40 * minute, message: 'newer', current: false }, ...history.versions] })
    update({ ...overview, files: [...overview.files].reverse() })
    await screen.findByText('text of 4')
    await user.click(within(screen.getByRole('dialog')).getByRole('button', { name: /^Go back to/ }))
    expect(api.rewind).toHaveBeenCalledWith('src/cart.ts', '2')
  })
  it('cannot go back to what is already there', async () => {
    const { user } = fixture()
    await screen.findByText('text of 2')
    await user.click(screen.getByRole('button', { name: /\+4 -6/ }))
    expect(await screen.findByText('This is the same as what you have now.')).toBeVisible()
    expect(screen.getByRole('button', { name: /^Go back to/ })).toBeDisabled()
  })
  it('compares two saved versions, keeps one, and filters files', async () => {
    const { api, user } = fixture()
    await screen.findByText('text of 2')
    await user.selectOptions(screen.getByLabelText('Compare with'), '1')
    await waitFor(() => expect(api.compare).toHaveBeenLastCalledWith('src/cart.ts', '2', '1', expect.anything()))
    await user.click(screen.getByRole('button', { name: 'Keep forever' }))
    expect(api.keep).toHaveBeenCalledWith('src/cart.ts', 2, true)
    await user.type(screen.getByLabelText('Find a file'), 'MENU')
    expect(screen.queryByRole('button', { name: /src\/cart\.ts/ })).toBeNull()
    expect(screen.getByRole('button', { name: /src\/menu\.ts/ })).toBeVisible()
  })
  it('reports a refused rewind and claims no success', async () => {
    const { api, user, report } = fixture()
    vi.mocked(api.rewind).mockRejectedValue(new Error('refused'))
    await screen.findByText('text of 2')
    await user.click(screen.getByRole('button', { name: /^Go back to/ }))
    await user.click(within(screen.getByRole('dialog')).getByRole('button', { name: /^Go back to/ }))
    await waitFor(() => expect(report).toHaveBeenCalled())
    expect(screen.queryByText(/is back to/)).toBeNull()
  })
})

describe('Protected sign', () => {
  const sign = (protection: Partial<LoopOverview['protection']>, connected = true) => protectionText({ ...overview, protection: { ...overview.protection, ...protection } }, connected)
  it('claims protection only when saves are being kept', () => {
    expect(sign({}).title).toBe('You’re protected')
    expect(sign({ state: 'watching' }).title).toBe('You’re protected')
    expect(sign({ last_saved: null }).title).toBe('Ready')
    expect(sign({ state: 'missed', missed: 1 })).toMatchObject({ tone: 'bad', title: 'Not protected' })
    expect(sign({ state: 'off' }).title).toBe('Not protected')
    expect(sign({ state: 'watching', uncovered: 1 })).toMatchObject({ tone: 'bad', title: 'Partly protected' })
    expect(sign({ state: 'watching', uncovered: 3 }).text).toContain('3 folders cannot be watched, so saves in them may be missed.')
    expect(sign({ state: 'missed', missed: 1, uncovered: 3 }).title).toBe('Not protected')
    expect(sign({}, false).title).toBe('Page disconnected')
    expect(protectionText(null, true).tone).toBe('quiet')
  })
})
