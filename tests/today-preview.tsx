// Browser-only preview of the real Today page with the desktop backend stubbed (no database, no IPC).
// Shows planner reasons, a finished pick and the Review slot.
const problem = (id: string, title: string, category: string, difficulty: string) => ({ id, title, category, difficulty, leetcodeUrl: `https://leetcode.com/problems/${id}/`, neetcodeUrl: null, orderIndex: 1, categoryOrder: 1 })
const plan = {
  streak: 3, xp: 1240, level: 'Large Plant',
  items: [
    { kind: 'Warm-up', problem: problem('two-sum', 'Two Sum', 'Arrays & Hashing', 'Easy'), estimatedMinutes: 15, reason: 'Continue Arrays & Hashing · 7 of 9 solved', done: true },
    { kind: 'Main problem', problem: problem('meeting-rooms-ii', 'Meeting Rooms II', 'Intervals', 'Medium'), estimatedMinutes: 30, reason: 'Retry · couldn’t solve 38 days ago', done: false },
    { kind: 'Review', problem: problem('longest-repeating-character-replacement', 'Longest Repeating Character Replacement', 'Sliding Window', 'Medium'), estimatedMinutes: 20, reason: 'Review · shaky solve 70 days ago; Sliding Window is a weak spot (3 of 7 sessions needed help)', done: false },
  ],
}
;(window as unknown as { __TAURI_INTERNALS__: unknown }).__TAURI_INTERNALS__ = {
  invoke: async (cmd: string) => cmd === 'list_offline_accepted' ? ['two-sum'] : null,
  transformCallback: () => 0,
  unregisterCallback: () => {},
  metadata: { currentWindow: { label: 'main' }, currentWebview: { windowLabel: 'main', label: 'main' } },
}
const [{ default: React }, { createRoot }, { TodayPage }] = await Promise.all([import('react'), import('react-dom/client'), import('../src/pages/TodayPage')])
await Promise.all(['spotify/spotify.css', 'styles.css', 'extras.css', 'curriculum.css', 'library.css', 'workspace.css', 'sidebar.css', 'study/study.css', 'leave-session.css', 'workflow.css'].map(f => import(`../src/${f}`)))
const ignore = () => {}
const study = { level: 4, crystals: 12, shelves: 3, items: [] }
const settings = { displayName: 'Kevin' }
createRoot(document.getElementById('root')!).render(<div className="app-shell sidebar-collapsed theme-warm-garden"><aside /><main>
  <TodayPage data={{ plan, week: [true, true, true, false, false, false, false], levelNumber: 5, levelFloorXp: 900, nextLevelXp: 1500, practicedCount: 82, problemCount: 150 } as never}
    settings={settings as never} study={study as never} active={null} onSwap={async () => {}} onStart={ignore} onResume={ignore} onStudy={ignore} />
</main></div>)
