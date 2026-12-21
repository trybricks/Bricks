import { describe, expect, it } from 'vitest'
import { classifyShellCommand } from '../../src/lib/features/conversation/timeline/classifyShell'

describe('classifyShellCommand', () => {
  describe('read commands', () => {
    it.each([
      ['cat src/lib/app.ts', 'app.ts'],
      ['head -n 20 src/main.rs', 'main.rs'],
      ['tail -n 50 /var/log/app.log', 'app.log'],
      ['nl -ba src/index.ts', 'index.ts'],
      ["sed -n '1,40p' src/lib/format.ts", 'format.ts'],
      ["sed -e 's/a/b/' src/lib/format.ts", 'format.ts'],
      ['bat src/lib/toolLine.ts', 'toolLine.ts'],
      ['less README.md', 'README.md'],
      ['wc -l src/app.ts', 'app.ts'],
      ['file dist/app.js', 'app.js'],
      ['stat package.json', 'package.json'],
      ['git show HEAD', 'git show'],
      ['git diff -- src/lib/app.ts', 'app.ts'],
      ['git log -n 5 --oneline', 'git log'],
      ['Get-Content C:\\Users\\dev\\notes.txt', 'notes.txt'],
    ])('classifies %s as read (target %s)', (command, target) => {
      const result = classifyShellCommand(command)
      expect(result.kind).toBe('read')
      expect(result.target).toBe(target)
    })

    it('treats sed -i, --in-place, -f/--file, and w/W/e commands or flags as run', () => {
      expect(classifyShellCommand("sed -i 's/foo/bar/g' src/a.ts").kind).toBe('run')
      expect(classifyShellCommand("sed -i.bak 's/foo/bar/' src/a.ts").kind).toBe('run')
      expect(classifyShellCommand("sed -ni 's/foo/bar/p' src/a.ts").kind).toBe('run')
      expect(classifyShellCommand("sed --in-place 's/foo/bar/' src/a.ts").kind).toBe('run')
      expect(classifyShellCommand('sed -f script.sed src/a.ts').kind).toBe('run')
      expect(classifyShellCommand('sed --file=script.sed src/a.ts').kind).toBe('run')
      expect(classifyShellCommand("sed -n 'w out.txt' src/a.ts").kind).toBe('run')
      expect(classifyShellCommand("sed 'W out.txt' src/a.ts").kind).toBe('run')
      expect(classifyShellCommand("sed 's/a/b/w out.txt' src/a.ts").kind).toBe('run')
      expect(classifyShellCommand("sed 's/a/b/gw out.txt' src/a.ts").kind).toBe('run')
      expect(classifyShellCommand("sed 's/.*/id/e' src/a.ts").kind).toBe('run')
      expect(classifyShellCommand("sed -e '1,5p' -e 'w out.txt' src/a.ts").kind).toBe('run')
      expect(classifyShellCommand("sed -es/a/b/w out.txt src/a.ts").kind).toBe('run')
    })

    it('keeps safe sed read expressions as read', () => {
      const result = classifyShellCommand("sed -e 's/-i/flag/' src/a.ts")
      expect(result.kind).toBe('read')
      expect(result.target).toBe('a.ts')
      expect(classifyShellCommand("sed -n '10,20p' src/a.ts").kind).toBe('read')
      expect(classifyShellCommand("sed -n '/write/p' src/a.ts").kind).toBe('read')
    })
  })

  describe('search commands', () => {
    it.each([
      ['rg classifyTool src', 'classifyTool'],
      ['grep -rn "TODO" src/', 'TODO'],
      ['egrep "foo|bar" src/index.ts', 'foo|bar'],
      ['fgrep -n "exact" src/index.ts', 'exact'],
      ['ag pattern src', 'pattern'],
      ['ack -i needle lib', 'needle'],
      ['git grep -n "handleClick"', 'handleClick'],
      ["find . -name '*.ts'", '*.ts'],
      ["find src -iname '*test*'", '*test*'],
      ["find . -path '*/timeline/*'", '*/timeline/*'],
      ['Select-String -Pattern "Error" -Path app.log', 'Error'],
    ])('classifies %s as search (target %s)', (command, target) => {
      const result = classifyShellCommand(command)
      expect(result.kind).toBe('search')
      expect(result.target).toBe(target)
    })

    it('handles quoted pipes inside search patterns', () => {
      const result = classifyShellCommand('rg "foo | bar" src/lib')
      expect(result.kind).toBe('search')
      expect(result.target).toBe('foo | bar')
    })
  })

  describe('list commands', () => {
    it.each([
      'ls -la src',
      'dir src',
      'tree -L 2 src',
      'fd ts src',
      'find . -maxdepth 2',
      'pwd',
      'which cargo',
      'type node',
      'whereis python3',
      'git status',
      'git status -s',
      'git branch',
      'git branch -a',
      'git branch --show-current',
      'git branch --list "feat/*"',
      'git ls-files',
      'Get-ChildItem src',
      'Test-Path package.json',
    ])('classifies %s as list', (command) => {
      expect(classifyShellCommand(command).kind).toBe('list')
    })

    it('classifies mutating find, fd, git branch, git -c, and git --ext-diff commands as run', () => {
      expect(classifyShellCommand("find . -name '*.tmp' -delete").kind).toBe('run')
      expect(classifyShellCommand("find . -name '*.ts' -exec rm {} +").kind).toBe('run')
      expect(classifyShellCommand("fd -e ts -x echo {}").kind).toBe('run')
      expect(classifyShellCommand('git branch new-branch').kind).toBe('run')
      expect(classifyShellCommand('git branch -D old-branch').kind).toBe('run')
      expect(classifyShellCommand('git branch -m old new').kind).toBe('run')
      expect(classifyShellCommand('git -c core.pager=cat diff').kind).toBe('run')
      expect(classifyShellCommand('git -ccore.pager=cat status').kind).toBe('run')
      expect(classifyShellCommand('git diff --ext-diff').kind).toBe('run')
      expect(classifyShellCommand('git show --ext-diff HEAD').kind).toBe('run')
      expect(classifyShellCommand('git log --ext-diff -n 3').kind).toBe('run')
    })
  })

  describe('verify commands', () => {
    it.each([
      ['cargo check', 'cargo check'],
      ['cargo test --workspace', 'cargo test'],
      ['cargo nextest run -p tauri-runtime-cef --lib', 'cargo nextest'],
      ['cargo clippy --all-targets', 'cargo clippy'],
      ['cargo build --release', 'cargo build'],
      ['cargo doc --no-deps', 'cargo doc'],
      ['npm test', 'npm test'],
      ['npm run check', 'npm run check'],
      ['npm run test:unit', 'npm run test:unit'],
      ['npm run test:types', 'npm run test:types'],
      ['npm run build', 'npm run build'],
      ['npm run lint', 'npm run lint'],
      ['npm run typecheck', 'npm run typecheck'],
      ['pnpm test', 'pnpm test'],
      ['pnpm --filter @tauri-apps/api build', 'pnpm build'],
      ['pnpm --filter @tauri-apps/api run typecheck', 'pnpm typecheck'],
      ['pnpm run check', 'pnpm check'],
      ['pnpm lint', 'pnpm lint'],
      ['pnpm exec tsc --noEmit', 'pnpm exec tsc'],
      ['yarn test', 'yarn test'],
      ['yarn run build', 'yarn build'],
      ['bun test', 'bun test'],
      ['npx vitest run', 'npx vitest'],
      ['npx jest --runInBand', 'npx jest'],
      ['npx eslint src/', 'npx eslint'],
      ['npx playwright test', 'npx playwright'],
      ['npx tsc --noEmit', 'npx tsc'],
      ['vitest run', 'vitest'],
      ['jest', 'jest'],
      ['pytest tests/', 'pytest'],
      ['python -m pytest tests/', 'python -m pytest'],
      ['python3 -m pytest -q', 'python3 -m pytest'],
      ['ruff check src/', 'ruff check'],
      ['mypy src/', 'mypy'],
      ['tsc --noEmit', 'tsc'],
      ['eslint .', 'eslint'],
      ['go test ./...', 'go test'],
      ['go vet ./...', 'go vet'],
      ['go build ./...', 'go build'],
      ['make test', 'make test'],
      ['make check', 'make check'],
      ['make build', 'make build'],
    ])('classifies %s as verify (target %s)', (command, target) => {
      const result = classifyShellCommand(command)
      expect(result.kind).toBe('verify')
      expect(result.target).toBe(target)
    })

    it('keeps verify when piped to read-only output filters', () => {
      const result = classifyShellCommand('cargo test 2>&1 | tail -n 40')
      expect(result.kind).toBe('verify')
      expect(result.target).toBe('cargo test')
    })

    it('classifies non-verify cargo/npm/ruff and --fix commands as run', () => {
      expect(classifyShellCommand('cargo run --bin app').kind).toBe('run')
      expect(classifyShellCommand('npm install lodash').kind).toBe('run')
      expect(classifyShellCommand('ruff format src/').kind).toBe('run')
      expect(classifyShellCommand('make deploy').kind).toBe('run')
      expect(classifyShellCommand('eslint --fix src/').kind).toBe('run')
      expect(classifyShellCommand('npx eslint --fix src/').kind).toBe('run')
      expect(classifyShellCommand('ruff check --fix src/').kind).toBe('run')
      expect(classifyShellCommand('cargo clippy --fix').kind).toBe('run')
      expect(classifyShellCommand('cargo clippy --fix --allow-dirty').kind).toBe('run')
      expect(classifyShellCommand('cargo clippy --allow-staged').kind).toBe('run')
      expect(classifyShellCommand('eslint --fix-dry-run src/').kind).toBe('verify')
    })

    it('classifies npx -c and npm exec -c/--call as run without inspecting the shell string', () => {
      expect(classifyShellCommand('npx -c "vitest run"')).toEqual({ kind: 'run', toolLabel: 'npx' })
      expect(classifyShellCommand('npm exec -c "eslint ."')).toEqual({ kind: 'run', toolLabel: 'npm exec' })
      expect(classifyShellCommand('npm exec --call "vitest run"')).toEqual({ kind: 'run', toolLabel: 'npm exec' })
      expect(classifyShellCommand('npx --call="vitest run"')).toEqual({ kind: 'run', toolLabel: 'npx' })
    })
  })

  describe('wrappers, pipelines, redirections, and chains', () => {
    it('strips harmless wrappers (cd, pushd, env, VAR=val, command, time, nice)', () => {
      expect(classifyShellCommand('cd apps/bricks-desktop && npm run check').kind).toBe('verify')
      expect(classifyShellCommand('pushd src && ls -la').kind).toBe('list')
      expect(classifyShellCommand('env FOO=bar rg pattern src').kind).toBe('search')
      expect(classifyShellCommand('NODE_ENV=test vitest run').kind).toBe('verify')
      expect(classifyShellCommand('command cat README.md').kind).toBe('read')
      expect(classifyShellCommand('time cargo check').kind).toBe('verify')
      expect(classifyShellCommand('nice -n 10 cargo test').kind).toBe('verify')
    })

    it('ignores harmless stdout/stderr redirections', () => {
      expect(classifyShellCommand('cargo test 2>&1').kind).toBe('verify')
      expect(classifyShellCommand('rg foo src 2>/dev/null').kind).toBe('search')
      expect(classifyShellCommand('ls src >/dev/null').kind).toBe('list')
      expect(classifyShellCommand('cat a.ts 1>&2').kind).toBe('read')
      expect(classifyShellCommand('git status &>/dev/null').kind).toBe('list')
    })

    it('classifies real file redirections and tee as run', () => {
      expect(classifyShellCommand('cat a.ts > b.ts').kind).toBe('run')
      expect(classifyShellCommand('rg foo src >> out.txt').kind).toBe('run')
      expect(classifyShellCommand('ls src | tee files.txt').kind).toBe('run')
      expect(classifyShellCommand('cat a.ts | head -n 10 | tee preview.txt').kind).toBe('run')
    })

    it('resolves all-exploration chains with priority search > read > list', () => {
      expect(classifyShellCommand('ls src && cat src/a.ts').kind).toBe('read')
      expect(classifyShellCommand('git status && git diff').kind).toBe('read')
      expect(classifyShellCommand('ls src && rg foo src | head -n 20').kind).toBe('search')
      expect(classifyShellCommand('cat src/a.ts | head -n 20').kind).toBe('read')
      expect(classifyShellCommand('ls src | wc -l').kind).toBe('read')
    })

    it('falls back to run for mixed chains or unsafe syntax', () => {
      expect(classifyShellCommand('ls src && rm -rf tmp').kind).toBe('run')
      expect(classifyShellCommand('touch stamp && cargo test').kind).toBe('run')
      expect(classifyShellCommand('cargo check && rg foo src').kind).toBe('run')
      expect(classifyShellCommand('cat $(echo file.ts)').kind).toBe('run')
      expect(classifyShellCommand('cat `echo file.ts`').kind).toBe('run')
      expect(classifyShellCommand('cat file.ts &').kind).toBe('run')
      expect(classifyShellCommand('').kind).toBe('run')
    })

    it('classifies bare wrapper segments as run', () => {
      expect(classifyShellCommand('cd src')).toEqual({ kind: 'run', toolLabel: 'cd' })
      expect(classifyShellCommand('pushd src')).toEqual({ kind: 'run', toolLabel: 'pushd' })
      expect(classifyShellCommand('popd')).toEqual({ kind: 'run', toolLabel: 'popd' })
      expect(classifyShellCommand('FOO=bar')).toEqual({ kind: 'run' })
    })

    it('strips Windows .exe suffix case-insensitively', () => {
      expect(classifyShellCommand('git.exe status').kind).toBe('list')
      expect(classifyShellCommand('"C:\\Program Files\\Git\\bin\\GIT.EXE" log -n 3').kind).toBe('read')
      expect(classifyShellCommand('cargo.EXE check').kind).toBe('verify')
      expect(classifyShellCommand('rg.exe needle src').kind).toBe('search')
    })

    it('ignores pwd and echo/printf separators when combined with other recognized segments', () => {
      expect(classifyShellCommand('pwd').kind).toBe('list')
      expect(classifyShellCommand('pwd && npx vitest run tests/unit/classify-shell.test.ts').kind).toBe('verify')
      expect(classifyShellCommand('cd apps/bricks-desktop && pwd && cargo check').kind).toBe('verify')
      expect(classifyShellCommand('echo hello && cargo test').kind).toBe('verify')
      expect(classifyShellCommand('cat a.ts; echo ---; rg -n foo src').kind).toBe('search')
      expect(classifyShellCommand('cat a.ts && printf "---\\n" && cat b.ts').kind).toBe('read')
      expect(classifyShellCommand('echo ---').kind).toBe('run')
      expect(classifyShellCommand('echo hi > out.txt; cat a.ts').kind).toBe('run')
      expect(classifyShellCommand('echo $(date); cat a.ts').kind).toBe('run')
    })
  })
})
