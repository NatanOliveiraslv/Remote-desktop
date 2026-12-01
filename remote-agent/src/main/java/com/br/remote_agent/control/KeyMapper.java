package com.br.remote_agent.control;

import java.awt.event.KeyEvent;
import java.util.HashMap;
import java.util.Map;

/**
 * Maps browser KeyboardEvent code and key strings to java.awt.event.KeyEvent virtual key codes.
 */
public final class KeyMapper {

    private static final Map<String, Integer> CODE_MAP = new HashMap<>();

    static {
        // Letters (A-Z)
        CODE_MAP.put("KeyA", KeyEvent.VK_A);
        CODE_MAP.put("KeyB", KeyEvent.VK_B);
        CODE_MAP.put("KeyC", KeyEvent.VK_C);
        CODE_MAP.put("KeyD", KeyEvent.VK_D);
        CODE_MAP.put("KeyE", KeyEvent.VK_E);
        CODE_MAP.put("KeyF", KeyEvent.VK_F);
        CODE_MAP.put("KeyG", KeyEvent.VK_G);
        CODE_MAP.put("KeyH", KeyEvent.VK_H);
        CODE_MAP.put("KeyI", KeyEvent.VK_I);
        CODE_MAP.put("KeyJ", KeyEvent.VK_J);
        CODE_MAP.put("KeyK", KeyEvent.VK_K);
        CODE_MAP.put("KeyL", KeyEvent.VK_L);
        CODE_MAP.put("KeyM", KeyEvent.VK_M);
        CODE_MAP.put("KeyN", KeyEvent.VK_N);
        CODE_MAP.put("KeyO", KeyEvent.VK_O);
        CODE_MAP.put("KeyP", KeyEvent.VK_P);
        CODE_MAP.put("KeyQ", KeyEvent.VK_Q);
        CODE_MAP.put("KeyR", KeyEvent.VK_R);
        CODE_MAP.put("KeyS", KeyEvent.VK_S);
        CODE_MAP.put("KeyT", KeyEvent.VK_T);
        CODE_MAP.put("KeyU", KeyEvent.VK_U);
        CODE_MAP.put("KeyV", KeyEvent.VK_V);
        CODE_MAP.put("KeyW", KeyEvent.VK_W);
        CODE_MAP.put("KeyX", KeyEvent.VK_X);
        CODE_MAP.put("KeyY", KeyEvent.VK_Y);
        CODE_MAP.put("KeyZ", KeyEvent.VK_Z);

        // Digits (top row)
        CODE_MAP.put("Digit0", KeyEvent.VK_0);
        CODE_MAP.put("Digit1", KeyEvent.VK_1);
        CODE_MAP.put("Digit2", KeyEvent.VK_2);
        CODE_MAP.put("Digit3", KeyEvent.VK_3);
        CODE_MAP.put("Digit4", KeyEvent.VK_4);
        CODE_MAP.put("Digit5", KeyEvent.VK_5);
        CODE_MAP.put("Digit6", KeyEvent.VK_6);
        CODE_MAP.put("Digit7", KeyEvent.VK_7);
        CODE_MAP.put("Digit8", KeyEvent.VK_8);
        CODE_MAP.put("Digit9", KeyEvent.VK_9);

        // Numpad
        CODE_MAP.put("Numpad0", KeyEvent.VK_NUMPAD0);
        CODE_MAP.put("Numpad1", KeyEvent.VK_NUMPAD1);
        CODE_MAP.put("Numpad2", KeyEvent.VK_NUMPAD2);
        CODE_MAP.put("Numpad3", KeyEvent.VK_NUMPAD3);
        CODE_MAP.put("Numpad4", KeyEvent.VK_NUMPAD4);
        CODE_MAP.put("Numpad5", KeyEvent.VK_NUMPAD5);
        CODE_MAP.put("Numpad6", KeyEvent.VK_NUMPAD6);
        CODE_MAP.put("Numpad7", KeyEvent.VK_NUMPAD7);
        CODE_MAP.put("Numpad8", KeyEvent.VK_NUMPAD8);
        CODE_MAP.put("Numpad9", KeyEvent.VK_NUMPAD9);
        CODE_MAP.put("NumpadMultiply", KeyEvent.VK_MULTIPLY);
        CODE_MAP.put("NumpadAdd", KeyEvent.VK_ADD);
        CODE_MAP.put("NumpadSubtract", KeyEvent.VK_SUBTRACT);
        CODE_MAP.put("NumpadDecimal", KeyEvent.VK_DECIMAL);
        CODE_MAP.put("NumpadDivide", KeyEvent.VK_DIVIDE);
        CODE_MAP.put("NumpadEnter", KeyEvent.VK_ENTER);

        // Function keys
        CODE_MAP.put("F1", KeyEvent.VK_F1);
        CODE_MAP.put("F2", KeyEvent.VK_F2);
        CODE_MAP.put("F3", KeyEvent.VK_F3);
        CODE_MAP.put("F4", KeyEvent.VK_F4);
        CODE_MAP.put("F5", KeyEvent.VK_F5);
        CODE_MAP.put("F6", KeyEvent.VK_F6);
        CODE_MAP.put("F7", KeyEvent.VK_F7);
        CODE_MAP.put("F8", KeyEvent.VK_F8);
        CODE_MAP.put("F9", KeyEvent.VK_F9);
        CODE_MAP.put("F10", KeyEvent.VK_F10);
        CODE_MAP.put("F11", KeyEvent.VK_F11);
        CODE_MAP.put("F12", KeyEvent.VK_F12);

        // Modifiers and Navigation
        CODE_MAP.put("Enter", KeyEvent.VK_ENTER);
        CODE_MAP.put("Escape", KeyEvent.VK_ESCAPE);
        CODE_MAP.put("Backspace", KeyEvent.VK_BACK_SPACE);
        CODE_MAP.put("Tab", KeyEvent.VK_TAB);
        CODE_MAP.put("Space", KeyEvent.VK_SPACE);
        CODE_MAP.put("ControlLeft", KeyEvent.VK_CONTROL);
        CODE_MAP.put("ControlRight", KeyEvent.VK_CONTROL);
        CODE_MAP.put("ShiftLeft", KeyEvent.VK_SHIFT);
        CODE_MAP.put("ShiftRight", KeyEvent.VK_SHIFT);
        CODE_MAP.put("AltLeft", KeyEvent.VK_ALT);
        CODE_MAP.put("AltRight", KeyEvent.VK_ALT_GRAPH);
        CODE_MAP.put("MetaLeft", KeyEvent.VK_META);
        CODE_MAP.put("MetaRight", KeyEvent.VK_META);
        CODE_MAP.put("ContextMenu", KeyEvent.VK_CONTEXT_MENU);

        CODE_MAP.put("CapsLock", KeyEvent.VK_CAPS_LOCK);
        CODE_MAP.put("NumLock", KeyEvent.VK_NUM_LOCK);
        CODE_MAP.put("ScrollLock", KeyEvent.VK_SCROLL_LOCK);
        CODE_MAP.put("PrintScreen", KeyEvent.VK_PRINTSCREEN);
        CODE_MAP.put("Pause", KeyEvent.VK_PAUSE);

        CODE_MAP.put("Insert", KeyEvent.VK_INSERT);
        CODE_MAP.put("Delete", KeyEvent.VK_DELETE);
        CODE_MAP.put("Home", KeyEvent.VK_HOME);
        CODE_MAP.put("End", KeyEvent.VK_END);
        CODE_MAP.put("PageUp", KeyEvent.VK_PAGE_UP);
        CODE_MAP.put("PageDown", KeyEvent.VK_PAGE_DOWN);

        CODE_MAP.put("ArrowUp", KeyEvent.VK_UP);
        CODE_MAP.put("ArrowDown", KeyEvent.VK_DOWN);
        CODE_MAP.put("ArrowLeft", KeyEvent.VK_LEFT);
        CODE_MAP.put("ArrowRight", KeyEvent.VK_RIGHT);

        // Punctuation and symbols (US / common)
        CODE_MAP.put("Minus", KeyEvent.VK_MINUS);
        CODE_MAP.put("Equal", KeyEvent.VK_EQUALS);
        CODE_MAP.put("BracketLeft", KeyEvent.VK_OPEN_BRACKET);
        CODE_MAP.put("BracketRight", KeyEvent.VK_CLOSE_BRACKET);
        CODE_MAP.put("Backslash", KeyEvent.VK_BACK_SLASH);
        CODE_MAP.put("Semicolon", KeyEvent.VK_SEMICOLON);
        CODE_MAP.put("Quote", KeyEvent.VK_QUOTE);
        CODE_MAP.put("Backquote", KeyEvent.VK_BACK_QUOTE);
        CODE_MAP.put("Comma", KeyEvent.VK_COMMA);
        CODE_MAP.put("Period", KeyEvent.VK_PERIOD);
        CODE_MAP.put("Slash", KeyEvent.VK_SLASH);
    }

    private KeyMapper() {
    }

    /**
     * Resolves the java.awt.event.KeyEvent virtual key code from browser code or key.
     * Returns null if unmapped.
     */
    public static Integer toKeyCode(String code, String key) {
        if (code != null && CODE_MAP.containsKey(code)) {
            return CODE_MAP.get(code);
        }

        // Fallback by key string for standard single characters
        if (key != null && key.length() == 1) {
            char c = Character.toUpperCase(key.charAt(0));
            if (c >= 'A' && c <= 'Z') {
                return (int) c;
            }
            if (c >= '0' && c <= '9') {
                return (int) c;
            }
            if (c == ' ') {
                return KeyEvent.VK_SPACE;
            }
            if (c == '\n' || c == '\r') {
                return KeyEvent.VK_ENTER;
            }
            if (c == '\t') {
                return KeyEvent.VK_TAB;
            }
        }

        return null;
    }
}
