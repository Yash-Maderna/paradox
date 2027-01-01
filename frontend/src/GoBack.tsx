import { lazy, Suspense, useEffect, useMemo, useRef, useState } from 'react'
import { DrawingPinFilledIcon } from '@radix-ui/react-icons'
import { ago, displayPath } from './format'
import { buildTimeline, defaultVersion, type TimelinePoint } from './timeline'
import type { Comparison, FileVersions, LoopOverview, LoopsApi } from './types'

const CodeDiff = lazy(() => import('./MonacoDiff'))

type Props = { api: LoopsApi; overview: LoopOverview | null; busy: boolean; theme: 'light' | 'dark'; onBusy: (busy: boolean) => void; onChanged: () => void; report: (reason: unknown) => void; remembered?: { current: string | null } }
type Shown = { key: string; value: Comparison }
type Asked = { path: string; point: TimelinePoint }
type Done = { path: string; text: string; undo?: string }

export function GoBack({ api, overview, busy, theme, onBusy, onChanged, report, remembered }: Props) {
  const [search, setSearch] = useState('')
  const [chosen, setChosen] = useState<string | null>(() => remembered?.current ?? null)
  const [picked, setPicked] = useState<{ path: string; version: string } | null>(null)
  const [against, setAgainst] = useState<{ path: string; version: string } | null>(null)
  const [history, setHistory] = useState<FileVersions | null>(null)
  const [shown, setShown] = useState<Shown | null>(null)
  const [done, setDone] = useState<Done | null>(null)
  const [asked, setAsked] = useState<Asked | null>(null)
  const dialog = useRef<HTMLDialogElement>(null)
  const scroll = useRef<HTMLDivElement>(null)

  const files = overview?.files ?? []
  // Stay on the first file shown: a later save elsewhere must not swap it.
  if (chosen === null && files.length) setChosen(files[0].path)
  const path = chosen
  const ready = history && history.path === path ? history : null
  const timeline = useMemo(() => ready ? buildTimeline(ready) : [], [ready])
  const points = timeline.filter((item): item is TimelinePoint => item.type === 'point')
  const wanted = picked?.path === path ? picked.version : null
  const version = points.some(point => point.version === wanted) ? wanted : ready ? defaultVersion(ready) : null
  const point = points.find(item => item.version === version)
  const other = against?.path === path && against.version !== version && points.some(item => item.version === against.version) ? against.version : null
  const key = JSON.stringify([path, version, other])
  const comparison = shown?.key === key ? shown.value : null

  // The overview is read again every few seconds, so saves made elsewhere appear.
  useEffect(() => {
    if (!path) return
    const controller = new AbortController()
    api.versions(path, controller.signal).then(setHistory).catch(reason => { if (!controller.signal.aborted) report(reason) })
    return () => controller.abort()
  }, [api, path, overview, report])
  useEffect(() => {
    if (!path || !version) return
    const controller = new AbortController()
    api.compare(path, version, other ?? undefined, controller.signal).then(value => setShown(previous =>
      // Keep the editor and its scroll position while nothing changed.
      previous?.key === key && previous.value.old_text === value.old_text && previous.value.new_text === value.new_text && previous.value.identical === value.identical ? previous : { key, value },
    )).catch(reason => { if (!controller.signal.aborted) report(reason) })
    return () => controller.abort()
  }, [api, path, version, other, key, overview, report])
  // Another tab in between must not lose the place.
  useEffect(() => { if (remembered) remembered.current = chosen }, [remembered, chosen])
  const loaded = ready?.path
  useEffect(() => { if (scroll.current) scroll.current.scrollLeft = scroll.current.scrollWidth }, [loaded])

  async function run(action: () => Promise<Done | null>) {
    if (busy) return
    onBusy(true); setDone(null)
    try { setDone(await action()); onChanged() }
    catch (reason) { report(reason) } finally { onBusy(false) }
  }
  function goBack() {
    dialog.current?.close()
    if (!asked) return
    const { path: target, point: { version: id, when } } = asked
    void run(async () => { const result = await api.rewind(target, id); setPicked(null); return { path: target, text: `${displayPath(target)} is back to ${when}.`, undo: String(result.undo) } })
  }
  function undo(last: Done) {
    void run(async () => { await api.rewind(last.path, last.undo!); setPicked(null); return { path: last.path, text: `Undone. ${displayPath(last.path)} is as it was before.` } })
  }
  function keep() {
    if (!path || !point?.id) return
    const { id, pinned } = point
    void run(async () => { await api.keep(path, id, !pinned); return null })
  }

  if (!overview) return <div className="loading" role="status">Looking for saved versions…</div>
  if (!files.length) return <div className="empty"><h2>No saved versions yet</h2><p>When you save a file, its versions appear here, and you can go back to any of them.</p></div>
  const visible = files.filter(file => file.path.toLowerCase().includes(search.trim().toLowerCase()))
  const removes = Boolean(point?.deleted)
  const same = Boolean(comparison?.identical)
  return <div className="content go-back">
    <aside className="files-pane"><header className="go-back-files"><h2>Your files</h2><input type="search" aria-label="Find a file" placeholder="Find a file" value={search} onChange={event => setSearch(event.target.value)} /></header>
      {visible.map(file => <button key={file.path} className={`version-file ${file.path === path ? 'selected' : ''}`} aria-current={file.path === path ? 'true' : undefined} title={displayPath(file.path)} onClick={() => { setChosen(file.path); setDone(null) }}><span className="mono truncate">{displayPath(file.path)}</span><small>{file.versions} saved {file.versions === 1 ? 'version' : 'versions'}, {ago(file.last_saved)}</small></button>)}
      {!visible.length && <p className="muted no-match">No file matches “{search}”.</p>}
    </aside>
    <section className="versions" aria-label="Saved versions">
      {done && <div role="status" className="banner notice">{done.text}{done.undo && <button disabled={busy} onClick={() => undo(done)}>Undo</button>}</div>}
      <header className="versions-heading"><h2 className="mono truncate" title={path ? displayPath(path) : undefined}>{path && displayPath(path)}</h2>{ready && <span className="muted">{ready.total > ready.versions.length ? `Newest ${ready.versions.length} of ${ready.total} versions` : `${ready.total} saved ${ready.total === 1 ? 'version' : 'versions'}`}</span>}</header>
      {!ready ? <div className="loading" role="status">Reading saved versions…</div> : <>
        <div className="timeline" ref={scroll} role="group" aria-label="Timeline"><ol>
          {timeline.map(item => item.type === 'commit'
            ? <li key={item.key} className="timeline-commit"><span className="commit-name" title={item.subject}>You committed “{item.subject}”</span></li>
            : <li key={item.key} className={`timeline-point ${item.commit ? 'committed' : ''}`}>{item.commit && <span className="commit-name" title={item.label}>You committed</span>}<button aria-pressed={item.version === version} title={`${new Date(item.time).toLocaleString()}: ${item.label}`} onClick={() => setPicked({ path: ready.path, version: item.version })}><span className="dot" /><span className="when">{item.when}{item.pinned && <DrawingPinFilledIcon aria-label="Kept" />}</span><span className="what">{item.label}</span></button></li>)}
          <li className="timeline-point now"><div><span className="dot" /><span className="when">Now</span></div></li>
        </ol></div>
        {point && <>
          <div className="version-actions"><p><strong>Looking at {point.when}, “{point.label}”</strong><span className="muted">{same && !other ? 'This is the same as what you have now.' : removes ? 'The file did not exist at this point.' : 'Only this file will change. The version you have now is kept too.'}</span></p>
            {point.id !== null && <button disabled={busy} onClick={keep}>{point.pinned ? 'Stop keeping' : 'Keep forever'}</button>}
            <button className="primary" disabled={busy || !comparison || (same && !other)} onClick={() => { setAsked({ path: ready.path, point }); dialog.current?.showModal() }}>Go back to {point.when}</button></div>
          <div className="version-sides"><strong>{point.when}</strong><label><span className="sr-only">Compare with</span><select value={other ?? ''} onChange={event => setAgainst(event.target.value ? { path: ready.path, version: event.target.value } : null)}><option value="">Now</option>{[...points].reverse().filter(item => item.version !== version).map(item => <option key={item.version} value={item.version}>{item.when}, {item.label}</option>)}</select></label></div>
          {!comparison ? <div className="loading" role="status">Comparing…</div> : comparison.binary ? <div className="empty"><p>This version is not text, so it cannot be shown.</p></div> : comparison.identical ? <div className="empty"><p>No differences between these two.</p></div> : <div className="code-diff version-diff"><Suspense fallback={<div className="loading">Loading code view…</div>}><CodeDiff diff={comparison} theme={theme} /></Suspense></div>}
        </>}
      </>}
    </section>
    <dialog ref={dialog} aria-labelledby="go-back-title"><h2 id="go-back-title">Go back to {asked?.point.when}?</h2><p><span className="mono">{asked && displayPath(asked.path)}</span> {asked?.point.deleted ? 'will be removed, because it did not exist at that point.' : `will be as it was then, “${asked?.point.label}”.`} No other file changes.</p><p>The version you have now is saved first, so you can undo this.</p><div className="toolbar"><button onClick={() => dialog.current?.close()}>Cancel</button><button className="primary" onClick={goBack}>Go back to {asked?.point.when}</button></div></dialog>
  </div>
}
