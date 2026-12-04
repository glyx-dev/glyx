// On macOS the shortcut modifier is Cmd (the event layer's `super`), not Ctrl: Cmd+Z, Cmd+A, Cmd+C, Cmd+X and Cmd+V in a text field, and the
// rich-text editor's Cmd+B and Cmd+I, are the same commands as the Ctrl ones elsewhere. Text controls receive the modifier as `ctrl`.
import { test, expect, afterEach } from 'bun:test';
import { mockBinding, restoreAllBindings } from '@glyx-dev/testing';
import { dispatchEvents, registerInput, setFocus } from './events.js';

const NODE = 4242;
const received: Array<{ key: string; ctrl: boolean; shift: boolean }> = [];

function press(keys: Array<{ key: string; pressed: boolean }>) {
  mockBinding('__glyx_pollEvents', () => keys.map((k) => ({ type: 'keyInput', key: k.key, pressed: k.pressed, text: '' })));
  dispatchEvents();
}

function setup(platform: string) {
  received.length = 0;
  mockBinding('__glyx_platform', () => platform);
  registerInput(NODE, { onKeyPress: (e: any) => received.push({ key: e.key, ctrl: e.ctrl, shift: e.shift }) });
  setFocus(NODE);
}

afterEach(() => {
  // Let go of everything the test held, so the modifier state does not leak into the next test.
  press([
    { key: 'SuperLeft', pressed: false }, { key: 'ControlLeft', pressed: false }, { key: 'ShiftLeft', pressed: false },
  ]);
  restoreAllBindings();
});

test('on macOS, Cmd+Z reaches a text field as the shortcut modifier', () => {
  setup('macos');
  press([{ key: 'SuperLeft', pressed: true }, { key: 'KeyZ', pressed: true }]);
  expect(received).toEqual([{ key: 'KeyZ', ctrl: true, shift: false }]);
});

test('on macOS, Cmd+Shift+Z is redo: the shift state still arrives', () => {
  setup('macos');
  press([{ key: 'SuperLeft', pressed: true }, { key: 'ShiftLeft', pressed: true }, { key: 'KeyZ', pressed: true }]);
  expect(received).toEqual([{ key: 'KeyZ', ctrl: true, shift: true }]);
});

test('on macOS, letting go of Cmd ends it', () => {
  setup('macos');
  press([{ key: 'SuperLeft', pressed: true }, { key: 'SuperLeft', pressed: false }, { key: 'KeyZ', pressed: true }]);
  expect(received).toEqual([{ key: 'KeyZ', ctrl: false, shift: false }]);
});

test('on macOS, Ctrl still works as it did', () => {
  setup('macos');
  press([{ key: 'ControlLeft', pressed: true }, { key: 'KeyA', pressed: true }]);
  expect(received).toEqual([{ key: 'KeyA', ctrl: true, shift: false }]);
});

test('on Windows the Windows key is not a shortcut modifier, only Ctrl is', () => {
  setup('windows');
  press([{ key: 'SuperLeft', pressed: true }, { key: 'KeyZ', pressed: true }]);
  expect(received).toEqual([{ key: 'KeyZ', ctrl: false, shift: false }]);
  received.length = 0;
  press([{ key: 'SuperLeft', pressed: false }, { key: 'ControlLeft', pressed: true }, { key: 'KeyZ', pressed: true }]);
  expect(received).toEqual([{ key: 'KeyZ', ctrl: true, shift: false }]);
});

test('with no platform binding at all (a plain test process) nothing changes', () => {
  received.length = 0;
  registerInput(NODE, { onKeyPress: (e: any) => received.push({ key: e.key, ctrl: e.ctrl, shift: e.shift }) });
  setFocus(NODE);
  mockBinding('__glyx_platform', undefined);
  press([{ key: 'SuperLeft', pressed: true }, { key: 'KeyZ', pressed: true }]);
  expect(received).toEqual([{ key: 'KeyZ', ctrl: false, shift: false }]);
});
