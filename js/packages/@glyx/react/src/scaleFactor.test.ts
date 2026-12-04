// The window's scale factor (physical pixels per logical pixel) reaches JavaScript as `glyxWindow.getScaleFactor()` and `devicePixelRatio`.
import { test, expect, afterEach } from 'bun:test';
import { mockBinding, restoreAllBindings } from '@glyx-dev/testing';
import { glyxWindow } from './api/window.js';

afterEach(() => restoreAllBindings());

test('getScaleFactor answers what the window reports', () => {
  mockBinding('__glyx_getScaleFactor', () => 2);
  expect(glyxWindow.getScaleFactor()).toBe(2);
  mockBinding('__glyx_getScaleFactor', () => 1.5);
  expect(glyxWindow.getScaleFactor()).toBe(1.5);
});

test('with no binding (a test process, or an older runner) the scale is 1', () => {
  mockBinding('__glyx_getScaleFactor', undefined);
  expect(glyxWindow.getScaleFactor()).toBe(1);
});
