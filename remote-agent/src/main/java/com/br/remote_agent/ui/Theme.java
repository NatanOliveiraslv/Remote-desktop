package com.br.remote_agent.ui;

import java.awt.Color;
import java.awt.Cursor;
import java.awt.Dimension;
import java.awt.Font;
import java.awt.Graphics;
import java.awt.Graphics2D;
import java.awt.RenderingHints;
import java.util.function.Consumer;

import javax.swing.BorderFactory;
import javax.swing.JButton;
import javax.swing.JFrame;
import javax.swing.JLabel;
import javax.swing.JPanel;
import javax.swing.JPasswordField;
import javax.swing.JTextField;
import javax.swing.JToggleButton;
import javax.swing.SwingConstants;
import javax.swing.border.Border;

/**
 * Shared dark theme for the Agent windows — same palette the session overlay
 * and consent dialogs already use, so every screen looks like one product.
 */
public final class Theme {

    public static final Color BG = new Color(18, 22, 27);
    public static final Color SURFACE = new Color(28, 34, 42);
    public static final Color SURFACE_2 = new Color(35, 43, 53);
    public static final Color BORDER = new Color(54, 64, 77);
    public static final Color TEXT = new Color(236, 240, 244);
    public static final Color MUTED = new Color(154, 166, 178);
    public static final Color ACCENT = new Color(90, 169, 255);
    public static final Color ACCENT_DARK = new Color(45, 110, 190);
    public static final Color SUCCESS = new Color(61, 220, 151);
    public static final Color DANGER = new Color(195, 55, 55);
    public static final Color WARN = new Color(245, 184, 76);

    public static final Font FONT = new Font("SansSerif", Font.PLAIN, 13);
    public static final Font FONT_BOLD = new Font("SansSerif", Font.BOLD, 13);
    public static final Font FONT_TITLE = new Font("SansSerif", Font.BOLD, 17);
    public static final Font FONT_SMALL = new Font("SansSerif", Font.PLAIN, 12);
    public static final Font FONT_SECTION = new Font("SansSerif", Font.BOLD, 11);

    private Theme() {
    }

    public static JFrame window(String title, int width) {
        JFrame frame = new JFrame(title);
        frame.setDefaultCloseOperation(JFrame.DO_NOTHING_ON_CLOSE);
        frame.getContentPane().setBackground(BG);
        frame.setResizable(false);
        frame.getRootPane().putClientProperty("agent.window.width", width);
        return frame;
    }

    /** Packs height to content, forces the design width, centers on screen. */
    public static void fit(JFrame frame) {
        frame.pack();
        Object width = frame.getRootPane().getClientProperty("agent.window.width");
        if (width instanceof Integer w) {
            frame.setSize(w, frame.getHeight());
        }
        frame.setLocationRelativeTo(null);
    }

    /** Re-packs after content changed (error/status), keeping design width. */
    public static void refit(JFrame frame) {
        java.awt.Point location = frame.getLocation();
        frame.pack();
        Object width = frame.getRootPane().getClientProperty("agent.window.width");
        if (width instanceof Integer w) {
            frame.setSize(w, frame.getHeight());
        }
        frame.setLocation(location);
    }

    public static JPanel panel() {
        JPanel panel = new JPanel();
        panel.setBackground(BG);
        return panel;
    }

    public static JLabel label(String text) {
        JLabel label = new JLabel(text);
        label.setForeground(TEXT);
        label.setFont(FONT);
        return label;
    }

    public static JLabel muted(String text) {
        JLabel label = new JLabel(text);
        label.setForeground(MUTED);
        label.setFont(FONT_SMALL);
        return label;
    }

    public static JLabel title(String text) {
        JLabel label = new JLabel(text);
        label.setForeground(TEXT);
        label.setFont(FONT_TITLE);
        return label;
    }

    public static JLabel section(String text) {
        JLabel label = new JLabel(text.toUpperCase());
        label.setForeground(MUTED);
        label.setFont(FONT_SECTION);
        return label;
    }

    public static JLabel fieldLabel(String text) {
        JLabel label = new JLabel(text);
        label.setForeground(MUTED);
        label.setFont(new Font("SansSerif", Font.BOLD, 12));
        return label;
    }

    public static JLabel link(String text, Runnable onClick) {
        JLabel label = new JLabel(text);
        label.setForeground(ACCENT);
        label.setFont(FONT_SMALL);
        label.setCursor(Cursor.getPredefinedCursor(Cursor.HAND_CURSOR));
        label.addMouseListener(new java.awt.event.MouseAdapter() {
            @Override
            public void mouseClicked(java.awt.event.MouseEvent e) {
                onClick.run();
            }
        });
        return label;
    }

    public static JTextField textField(String value) {
        JTextField field = new JTextField(value);
        styleField(field);
        return field;
    }

    public static JPasswordField passwordField() {
        JPasswordField field = new JPasswordField();
        styleField(field);
        return field;
    }

    private static void styleField(JTextField field) {
        field.setBackground(SURFACE);
        field.setForeground(TEXT);
        field.setCaretColor(TEXT);
        field.setFont(FONT);
        field.setBorder(BorderFactory.createCompoundBorder(
                BorderFactory.createLineBorder(BORDER, 1),
                BorderFactory.createEmptyBorder(8, 10, 8, 10)));
    }

    public static JButton primaryButton(String text) {
        return button(text, ACCENT_DARK, Color.WHITE, null);
    }

    public static JButton ghostButton(String text) {
        return button(text, BG, TEXT, BorderFactory.createLineBorder(BORDER, 1));
    }

    public static JButton dangerButton(String text) {
        return button(text, DANGER, Color.WHITE, null);
    }

    public static JButton googleButton() {
        JButton button = button("Entrar com Google", Color.WHITE, new Color(31, 31, 31), null);
        button.setIcon(new GoogleIcon(18));
        button.setIconTextGap(10);
        return button;
    }

    private static JButton button(String text, Color bg, Color fg, Border border) {
        JButton button = new JButton(text);
        button.setBackground(bg);
        button.setForeground(fg);
        button.setFont(FONT_BOLD);
        button.setFocusPainted(false);
        button.setOpaque(true);
        button.setBorder(border != null ? border : BorderFactory.createEmptyBorder(10, 14, 10, 14));
        if (border != null) {
            button.setBorder(BorderFactory.createCompoundBorder(border,
                    BorderFactory.createEmptyBorder(9, 14, 9, 14)));
        }
        button.setCursor(Cursor.getPredefinedCursor(Cursor.HAND_CURSOR));
        return button;
    }

    /** Blue rounded logo mark with a glyph, as in the approved layout. */
    public static JLabel logoMark(String glyph) {
        JLabel label = new JLabel(glyph, SwingConstants.CENTER);
        label.setFont(new Font("SansSerif", Font.PLAIN, 22));
        label.setOpaque(true);
        label.setBackground(ACCENT_DARK);
        label.setForeground(Color.WHITE);
        label.setPreferredSize(new Dimension(44, 44));
        label.setBorder(BorderFactory.createLineBorder(ACCENT_DARK, 1));
        return label;
    }

    /** iOS-style on/off switch used by the settings and main window. */
    public static final class ToggleSwitch extends JToggleButton {
        public ToggleSwitch(boolean selected) {
            super();
            setSelected(selected);
            setPreferredSize(new Dimension(46, 26));
            setFocusPainted(false);
            setBorderPainted(false);
            setContentAreaFilled(false);
            setCursor(Cursor.getPredefinedCursor(Cursor.HAND_CURSOR));
        }

        @Override
        protected void paintComponent(Graphics g) {
            Graphics2D g2 = (Graphics2D) g.create();
            g2.setRenderingHint(RenderingHints.KEY_ANTIALIASING, RenderingHints.VALUE_ANTIALIAS_ON);
            int w = getWidth();
            int h = getHeight();
            g2.setColor(isSelected() ? ACCENT_DARK : SURFACE_2);
            g2.fillRoundRect(0, 0, w, h, h, h);
            if (!isSelected()) {
                g2.setColor(BORDER);
                g2.drawRoundRect(0, 0, w - 1, h - 1, h, h);
            }
            int knob = h - 6;
            int x = isSelected() ? w - knob - 3 : 3;
            g2.setColor(isSelected() ? Color.WHITE : MUTED);
            g2.fillOval(x, 3, knob, knob);
            g2.dispose();
        }
    }

    /** Segmented control (Baixa | Média | Alta) for the quality setting. */
    public static final class SegmentedControl extends JPanel {
        private final JButton[] buttons;
        private int selectedIndex;
        private Consumer<Integer> onChange;

        public SegmentedControl(String[] options, int selectedIndex) {
            super(new java.awt.GridLayout(1, options.length, 0, 0));
            setBackground(SURFACE);
            setBorder(BorderFactory.createLineBorder(BORDER, 1));
            this.selectedIndex = selectedIndex;
            this.buttons = new JButton[options.length];
            for (int i = 0; i < options.length; i++) {
                JButton button = new JButton(options[i]);
                button.setFont(FONT);
                button.setFocusPainted(false);
                button.setBorderPainted(false);
                button.setOpaque(true);
                button.setCursor(Cursor.getPredefinedCursor(Cursor.HAND_CURSOR));
                final int index = i;
                button.addActionListener(e -> select(index, true));
                buttons[i] = button;
                add(button);
            }
            refresh();
        }

        public void setOnChange(Consumer<Integer> onChange) {
            this.onChange = onChange;
        }

        public int selectedIndex() {
            return selectedIndex;
        }

        public void select(int index, boolean notify) {
            selectedIndex = index;
            refresh();
            if (notify && onChange != null) {
                onChange.accept(index);
            }
        }

        private void refresh() {
            for (int i = 0; i < buttons.length; i++) {
                boolean on = i == selectedIndex;
                buttons[i].setBackground(on ? ACCENT_DARK : SURFACE);
                buttons[i].setForeground(on ? Color.WHITE : MUTED);
                buttons[i].setFont(on ? FONT_BOLD : FONT);
            }
        }
    }

    /** The multicolor Google "G", drawn so no image asset is needed. */
    static final class GoogleIcon implements javax.swing.Icon {
        private final int size;

        GoogleIcon(int size) {
            this.size = size;
        }

        @Override
        public int getIconWidth() {
            return size;
        }

        @Override
        public int getIconHeight() {
            return size;
        }

        @Override
        public void paintIcon(java.awt.Component c, Graphics g, int x, int y) {
            Graphics2D g2 = (Graphics2D) g.create();
            g2.setRenderingHint(RenderingHints.KEY_ANTIALIASING, RenderingHints.VALUE_ANTIALIAS_ON);
            int s = size;
            int stroke = Math.max(2, s / 5);
            g2.setStroke(new java.awt.BasicStroke(stroke, java.awt.BasicStroke.CAP_BUTT,
                    java.awt.BasicStroke.JOIN_MITER));
            int inset = stroke / 2 + 1;
            int d = s - inset * 2;
            // Arcs approximating the Google G: red top, yellow left, green bottom, blue right.
            g2.setColor(new Color(234, 67, 53));
            g2.drawArc(x + inset, y + inset, d, d, 40, 110);
            g2.setColor(new Color(251, 188, 5));
            g2.drawArc(x + inset, y + inset, d, d, 150, 80);
            g2.setColor(new Color(52, 168, 83));
            g2.drawArc(x + inset, y + inset, d, d, 230, 80);
            g2.setColor(new Color(66, 133, 244));
            g2.drawArc(x + inset, y + inset, d, d, 310, 50);
            g2.fillRect(x + s / 2, y + s / 2 - stroke / 2, s / 2 - inset, stroke);
            g2.dispose();
        }
    }
}
