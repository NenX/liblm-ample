#!/usr/bin/env node
const x = require('@lm_fe/lm_x')
if (process.argv[2] === 'gui') {
  if (process.argv[3] === '--lm-x-gui-child') {
    x.gui()
  } else {
    const { spawn } = require('node:child_process')
    const gui = spawn(
      process.execPath,
      [process.argv[1], 'gui', '--lm-x-gui-child'],
      { detached: true, stdio: 'ignore', windowsHide: true },
    )
    gui.once('spawn', () => gui.unref())
    gui.once('error', (error) => {
      console.error(`Failed to start GUI: ${error.message}`)
      process.exitCode = 1
    })
  }
} else if (process.argv.length > 2) {
  x.cli(process.argv.slice(1))
} else {
  x.prompt()
}

