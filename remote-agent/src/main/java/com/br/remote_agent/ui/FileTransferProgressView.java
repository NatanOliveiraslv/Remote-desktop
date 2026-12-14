package com.br.remote_agent.ui;

import java.awt.BorderLayout;
import java.awt.Color;
import java.awt.Dimension;
import java.awt.FlowLayout;
import java.awt.Font;
import java.awt.Window;
import java.util.UUID;
import java.util.function.Consumer;

import javax.swing.BorderFactory;
import javax.swing.JButton;
import javax.swing.JLabel;
import javax.swing.JPanel;
import javax.swing.JProgressBar;
import javax.swing.SwingUtilities;
import javax.swing.Timer;

/**
 * Compact transfer progress panel embedded in the {@link ActiveSessionOverlay}:
 * file name, direction (Recebendo/Enviando), percent, bytes transferred vs total
 * and a Cancel button. All public methods are safe to call from any thread
 * (WebSocket / sender threads) — updates are marshalled onto the Swing EDT.
 */
public final class FileTransferProgressView extends JPanel {

    private static final Color BG = new Color(18, 22, 27);
    private static final Color SURFACE = new Color(28, 34, 42);
    private static final Color BORDER = new Color(54, 64, 77);
    private static final Color TEXT = new Color(236, 240, 244);
    private static final Color MUTED = new Color(154, 166, 178);
    private static final Color ACCENT = new Color(90, 169, 255);
    private static final Color SUCCESS = new Color(61, 220, 151);
    private static final Color FAILURE = new Color(235, 87, 87);
    private static final Color CANCEL_BG = new Color(185, 58, 58);

    private static final int FINISH_VISIBLE_MS = 3000;

    private final JLabel titleLabel = new JLabel();
    private final JLabel bytesLabel = new JLabel();
    private final JProgressBar progressBar = new JProgressBar(0, 100);
    private final JButton cancelButton = new JButton("Cancelar");
    private final JLabel statusLabel = new JLabel();

    private volatile UUID activeTransferId;
    private volatile Consumer<UUID> onCancel;
    private Timer hideTimer;

    public FileTransferProgressView() {
        super(new BorderLayout(0, 4));
        setBackground(BG);
        setBorder(BorderFactory.createCompoundBorder(
                BorderFactory.createLineBorder(BORDER, 1),
                BorderFactory.createEmptyBorder(8, 10, 8, 10)));

        titleLabel.setForeground(TEXT);
        titleLabel.setFont(new Font("SansSerif", Font.BOLD, 12));
        bytesLabel.setForeground(MUTED);
        bytesLabel.setFont(new Font("SansSerif", Font.PLAIN, 11));
        statusLabel.setForeground(MUTED);
        statusLabel.setFont(new Font("SansSerif", Font.PLAIN, 11));

        progressBar.setStringPainted(true);
        progressBar.setForeground(ACCENT);
        progressBar.setBackground(SURFACE);
        progressBar.setBorderPainted(false);
        progressBar.setPreferredSize(new Dimension(280, 14));
        progressBar.setFont(new Font("SansSerif", Font.BOLD, 10));

        cancelButton.setBackground(CANCEL_BG);
        cancelButton.setForeground(Color.WHITE);
        cancelButton.setFocusPainted(false);
        cancelButton.setBorderPainted(false);
        cancelButton.setOpaque(true);
        cancelButton.setFont(new Font("SansSerif", Font.BOLD, 11));
        cancelButton.setPreferredSize(new Dimension(84, 24));
        cancelButton.addActionListener(e -> {
            UUID id = activeTransferId;
            Consumer<UUID> handler = onCancel;
            if (id != null && handler != null) {
                handler.accept(id);
            }
        });

        JPanel header = new JPanel(new BorderLayout(8, 0));
        header.setBackground(BG);
        header.add(titleLabel, BorderLayout.WEST);
        header.add(cancelButton, BorderLayout.EAST);

        JPanel bottom = new JPanel(new FlowLayout(FlowLayout.LEFT, 0, 0));
        bottom.setBackground(BG);
        bottom.add(bytesLabel);
        bottom.add(new JLabel("   "));
        bottom.add(statusLabel);

        add(header, BorderLayout.NORTH);
        add(progressBar, BorderLayout.CENTER);
        add(bottom, BorderLayout.SOUTH);
        setVisible(false);
    }

    public void setCancelHandler(Consumer<UUID> onCancel) {
        this.onCancel = onCancel;
    }

    public void showTransfer(UUID transferId, String fileName, long totalBytes, boolean incoming) {
        if (SwingUtilities.isEventDispatchThread()) {
            showTransferOnEdt(transferId, fileName, totalBytes, incoming);
        } else {
            SwingUtilities.invokeLater(() -> showTransferOnEdt(transferId, fileName, totalBytes, incoming));
        }
    }

    public void updateProgress(UUID transferId, long bytesTransferred, long totalBytes) {
        if (SwingUtilities.isEventDispatchThread()) {
            updateProgressOnEdt(transferId, bytesTransferred, totalBytes);
        } else {
            SwingUtilities.invokeLater(() -> updateProgressOnEdt(transferId, bytesTransferred, totalBytes));
        }
    }

    public void finishTransfer(UUID transferId, String fileName, boolean success, String message) {
        if (SwingUtilities.isEventDispatchThread()) {
            finishTransferOnEdt(transferId, fileName, success, message);
        } else {
            SwingUtilities.invokeLater(() -> finishTransferOnEdt(transferId, fileName, success, message));
        }
    }

    public void hideNow() {
        if (SwingUtilities.isEventDispatchThread()) {
            hideNowOnEdt();
        } else {
            SwingUtilities.invokeLater(this::hideNowOnEdt);
        }
    }

    private void showTransferOnEdt(UUID transferId, String fileName, long totalBytes, boolean incoming) {
        stopHideTimer();
        activeTransferId = transferId;
        String direction = incoming ? "Recebendo" : "Enviando";
        titleLabel.setText(direction + ": " + fileName);
        bytesLabel.setText("0 de " + FileTransferConsentDialog.formatBytes(totalBytes));
        statusLabel.setText("Em andamento…");
        statusLabel.setForeground(MUTED);
        progressBar.setValue(0);
        progressBar.setString("0%");
        progressBar.setForeground(ACCENT);
        cancelButton.setEnabled(true);
        cancelButton.setVisible(true);
        setVisible(true);
        repackWindow();
    }

    private void updateProgressOnEdt(UUID transferId, long bytesTransferred, long totalBytes) {
        if (!transferId.equals(activeTransferId) || !isVisible()) {
            return;
        }
        int pct = totalBytes > 0 ? (int) Math.min(100, (bytesTransferred * 100L) / totalBytes) : 0;
        progressBar.setValue(pct);
        progressBar.setString(pct + "%");
        bytesLabel.setText(FileTransferConsentDialog.formatBytes(bytesTransferred)
                + " de " + FileTransferConsentDialog.formatBytes(totalBytes));
    }

    private void finishTransferOnEdt(UUID transferId, String fileName, boolean success, String message) {
        if (!transferId.equals(activeTransferId) && isVisible()) {
            // A newer transfer already replaced this one; don't hide it.
            return;
        }
        activeTransferId = null;
        cancelButton.setEnabled(false);
        cancelButton.setVisible(false);
        progressBar.setValue(success ? 100 : progressBar.getValue());
        progressBar.setString(success ? "100%" : progressBar.getValue() + "%");
        progressBar.setForeground(success ? SUCCESS : FAILURE);
        statusLabel.setText(message != null && !message.isBlank() ? message : (success ? "Concluído" : "Falhou"));
        statusLabel.setForeground(success ? SUCCESS : FAILURE);
        setVisible(true);
        repackWindow();
        stopHideTimer();
        hideTimer = new Timer(FINISH_VISIBLE_MS, e -> hideNowOnEdt());
        hideTimer.setRepeats(false);
        hideTimer.start();
    }

    private void hideNowOnEdt() {
        stopHideTimer();
        activeTransferId = null;
        setVisible(false);
        repackWindow();
    }

    // The overlay frame was pack()ed while this panel was hidden, so the
    // window has no room for the progress area: setVisible(true) +
    // revalidate() alone lays the panel out with ~0 height inside the
    // unchanged window and the bar never appears. Re-pack the window
    // ancestor so it grows/shrinks with the panel, keeping the right edge
    // anchored (the overlay sits at the top-right of the screen).
    private void repackWindow() {
        Window window = SwingUtilities.getWindowAncestor(this);
        if (window == null) {
            revalidate();
            repaint();
            return;
        }
        int rightEdge = window.getX() + window.getWidth();
        int y = window.getY();
        window.pack();
        window.setLocation(rightEdge - window.getWidth(), y);
    }

    private void stopHideTimer() {
        if (hideTimer != null) {
            hideTimer.stop();
            hideTimer = null;
        }
    }
}
