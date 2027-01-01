import { ago, clock } from './format'
import type { FileVersions, LoopOverview, SavedVersion } from './types'

export type TimelinePoint = { type: 'point'; key: string; version: string; id: number | null; time: number; when: string; label: string; pinned: boolean; deleted: boolean; commit: boolean }
export type TimelineCommit = { type: 'commit'; key: string; time: number; subject: string }
export type TimelineItem = TimelinePoint | TimelineCommit

export function versionLabel(version: SavedVersion): string {
  if (version.deleted) return 'file deleted'
  if (version.kind === 'safety') return version.message === 'before rewind' ? 'before going back' : 'before a Git action'
  return version.message || 'saved'
}

/** Oldest first. The latest commit is a point to go back to; older ones are marks. */
export function buildTimeline(history: FileVersions): TimelineItem[] {
  const items: TimelineItem[] = history.versions.map(version => ({ type: 'point', key: String(version.id), version: String(version.id), id: version.id, time: version.time, when: clock(version.time), label: versionLabel(version), pinned: version.pinned, deleted: version.deleted, commit: false }))
  const oldest = Math.min(...history.versions.map(version => version.time))
  history.commits.forEach((commit, index) => {
    if (index === 0 && history.committed) items.push({ type: 'point', key: 'HEAD', version: 'HEAD', id: null, time: commit.time, when: clock(commit.time), label: commit.subject, pinned: false, deleted: false, commit: true })
    else if (commit.time >= oldest) items.push({ type: 'commit', key: commit.sha, time: commit.time, subject: commit.subject })
  })
  // Saved versions arrive newest first; equal times keep their saved order.
  items.sort((a, b) => a.time - b.time || Number(a.key) - Number(b.key) || 0)
  // "Go back to 6:46 PM" must name one version, so these show their seconds.
  const points = items.filter((item): item is TimelinePoint => item.type === 'point')
  const same = new Map<string, number>()
  for (const point of points) same.set(point.when, (same.get(point.when) ?? 0) + 1)
  for (const point of points) if (same.get(point.when)! > 1) point.when = clock(point.time, true)
  return items
}

/** The newest version that differs from the file as it is now. */
export function defaultVersion(history: FileVersions): string | null {
  const different = history.versions.find(version => !version.current && !version.deleted)
  if (different) return String(different.id)
  if (history.committed && history.commits.length) return 'HEAD'
  return history.versions.length ? String(history.versions[0].id) : null
}

export function protectionText(overview: LoopOverview | null, connected: boolean): { tone: 'good' | 'bad' | 'quiet'; title: string; text: string } {
  if (!connected) return { tone: 'bad', title: 'Page disconnected', text: 'Run paradox ui again.' }
  if (!overview) return { tone: 'quiet', title: 'Checking…', text: 'Looking at your saved versions.' }
  const { state, missed, uncovered, last_saved: last, today } = overview.protection
  const saved = last === null ? 'No copy saved yet.' : `Last copy saved ${ago(last)}.`
  if (state === 'missed') return { tone: 'bad', title: 'Not protected', text: `${missed} changed ${missed === 1 ? 'file is' : 'files are'} not saved. ${saved}` }
  if (state === 'off') return { tone: 'bad', title: 'Not protected', text: saved }
  const copies = last === null ? saved : `${saved} ${today} ${today === 1 ? 'copy' : 'copies'} today.`
  if (uncovered > 0) return { tone: 'bad', title: 'Partly protected', text: `${uncovered} ${uncovered === 1 ? 'folder' : 'folders'} cannot be watched, so saves in ${uncovered === 1 ? 'it' : 'them'} may be missed. ${copies}` }
  if (last === null) return { tone: 'quiet', title: 'Ready', text: 'No copy saved yet. Save a file to check that it works.' }
  return { tone: 'good', title: 'You’re protected', text: copies }
}
