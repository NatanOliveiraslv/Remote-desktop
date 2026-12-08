package com.br.remote_agent.ui;

import java.awt.BorderLayout;
import java.awt.Color;
import java.awt.Dimension;
import java.awt.FlowLayout;
import java.awt.Font;
import java.awt.GraphicsEnvironment;
import java.awt.Rectangle;
import java.nio.file.Path;
import java.util.UUID;
import java.util.function.Consumer;

import javax.swing.BorderFactory;
import javax.swing.BoxLayout;
import javax.swing.JButton;
import javax.swing.JFileChooser;
import javax.swing.JFrame;
import javax.swing.JLabel;
import javax.swing.JPanel;
import javax.swing.SwingUtilities;
import javax.swing.Timer;

/**
 * Permanent always-on-top indicator shown on the remote PC while a session is active,
 * allowing the local user to terminate the remote session immediately, see how long
 * it has been running, where received files go, and follow file transfers in both
 * directions (progress is embedded here instead of a separate floating window).
 */
public final class ActiveSessionOverlay {

    private static final Color BG = new Color(18, 22, 27);
    private static final Color BORDER = new Color(54, 64, 77);
    private static final Color ONLINE_DOT = new Color(61, 220, 151);
    private static final Color TEXT = new Color(236, 240, 244);
    private static final Color MUTED = new Color(154, 166, 178);
    private static final Color DANGER_BG = new Color(195, 55, 55);
    private static final Color SEND_BG = new Color(45, 110, 190);

    private volatile JFrame frame;
    private volatile JLabel elapsedLabel;
    private volatile FileTransferProgressView progressView;
    private volatile Consumer<UUID> pendingCancelHandler;
    private volatile Timer elapsedTimer;
    private volatile long sessionStartMs;

    public void show(String requestedBy, Runnable onTerminate) {
        show(requestedBy, onTerminate, null, null);
    }

    public void show(String requestedBy, Runnable onTerminate, Consumer<Path> onSendFile) {
        show(requestedBy, onTerminate, onSendFile, null);
    }

    public void show(String requestedBy, Runnable onTerminate, Consumer<Path> onSendFile, Path destinationDir) {
        if (GraphicsEnvironment.isHeadless()) {
            return;
        }

        SwingUtilities.invokeLater(() -> {
            closeOnEdt();

            JFrame overlay = new JFrame("Sessão Remota Ativa");
            overlay.setUndecorated(true);
            overlay.setAlwaysOnTop(true);
            overlay.setType(JFrame.Type.UTILITY);
            overlay.setDefaultCloseOperation(JFrame.DO_NOTHING_ON_CLOSE);

            JPanel root = new JPanel(new BorderLayout(0, 6));
            root.setBackground(BG);
            root.setBorder(BorderFactory.createCompoundBorder(
                    BorderFactory.createLineBorder(BORDER, 1),
                    BorderFactory.createEmptyBorder(6, 10, 8, 10)));

            // --- Top row: status dot, who is connected, elapsed time, actions ---
            JPanel topRow = new JPanel(new FlowLayout(FlowLayout.LEFT, 8, 0));
            topRow.setBackground(BG);

            JLabel dot = new JLabel("●");
            dot.setForeground(ONLINE_DOT);
            dot.setFont(new Font("SansSerif", Font.BOLD, 12));

            JPanel statusLines = new JPanel();
            statusLines.setLayout(new BoxLayout(statusLines, BoxLayout.Y_AXIS));
            statusLines.setBackground(BG);

            String labelText = (requestedBy != null && !requestedBy.isBlank())
                    ? "Acesso remoto: " + requestedBy
                    : "Acesso remoto ativo";
            JLabel statusLabel = new JLabel(labelText);
            statusLabel.setForeground(TEXT);
            statusLabel.setFont(new Font("SansSerif", Font.BOLD, 12));

            String destText = destinationDir != null
                    ? "Arquivos recebidos em: " + destinationDir.toAbsolutePath()
                    : "Arquivos recebidos em: Downloads/RemoteDesktop";
            JLabel destLabel = new JLabel(destText);
            destLabel.setForeground(MUTED);
            destLabel.setFont(new Font("SansSerif", Font.PLAIN, 11));

            statusLines.add(statusLabel);
            statusLines.add(destLabel);

            elapsedLabel = new JLabel("00:00");
            elapsedLabel.setForeground(MUTED);
            elapsedLabel.setFont(new Font("Monospaced", Font.BOLD, 12));
            elapsedLabel.setToolTipText("Tempo de sessão");

            topRow.add(dot);
            topRow.add(statusLines);
            topRow.add(elapsedLabel);

            if (onSendFile != null) {
                JButton sendFileButton = new JButton("Enviar arquivo");
                sendFileButton.setBackground(SEND_BG);
                sendFileButton.setForeground(Color.WHITE);
                sendFileButton.setFocusPainted(false);
                sendFileButton.setBorderPainted(false);
                sendFileButton.setOpaque(true);
                sendFileButton.setFont(new Font("SansSerif", Font.BOLD, 12));
                sendFileButton.setPreferredSize(new Dimension(118, 28));
                sendFileButton.addActionListener(e -> {
                    JFileChooser chooser = new JFileChooser();
                    chooser.setDialogTitle("Selecionar arquivo para enviar ao Client");
                    if (chooser.showOpenDialog(overlay) == JFileChooser.APPROVE_OPTION
                            && chooser.getSelectedFile() != null) {
                        onSendFile.accept(chooser.getSelectedFile().toPath());
                    }
                });
                topRow.add(sendFileButton);
            }

            JButton stopButton = new JButton("Encerrar agora");
            stopButton.setBackground(DANGER_BG);
            stopButton.setForeground(Color.WHITE);
            stopButton.setFocusPainted(false);
            stopButton.setBorderPainted(false);
            stopButton.setOpaque(true);
            stopButton.setFont(new Font("SansSerif", Font.BOLD, 12));
            stopButton.setPreferredSize(new Dimension(122, 28));
            stopButton.addActionListener(e -> {
                closeOnEdt();
                if (onTerminate != null) {
                    onTerminate.run();
                }
            });
            topRow.add(stopButton);

            root.add(topRow, BorderLayout.NORTH);

            // --- Embedded transfer progress (hidden until a transfer starts) ---
            FileTransferProgressView progress = new FileTransferProgressView();
            Consumer<UUID> cancelHandler = pendingCancelHandler;
            if (cancelHandler != null) {
                progress.setCancelHandler(cancelHandler);
            }
            this.progressView = progress;
            root.add(progress, BorderLayout.CENTER);

            overlay.setContentPane(root);
            overlay.pack();

            // Position at top-right of primary screen
            Rectangle bounds = GraphicsEnvironment
                    .getLocalGraphicsEnvironment()
                    .getDefaultScreenDevice()
                    .getDefaultConfiguration()
                    .getBounds();
            int x = bounds.x + bounds.width - overlay.getWidth() - 16;
            int y = bounds.y + 16;
            overlay.setLocation(x, y);

            this.frame = overlay;
            this.sessionStartMs = System.currentTimeMillis();
            startElapsedTimer();
            overlay.setVisible(true);
        });
    }

    /** Shows (or replaces) the embedded transfer progress. Safe from any thread. */
    public void showTransferProgress(UUID transferId, String fileName, long totalBytes, boolean incoming) {
        FileTransferProgressView view = this.progressView;
        if (view != null) {
            view.showTransfer(transferId, fileName, totalBytes, incoming);
        }
    }

    /** Updates the embedded transfer progress. Safe from any thread. */
    public void updateTransferProgress(UUID transferId, long bytesTransferred, long totalBytes) {
        FileTransferProgressView view = this.progressView;
        if (view != null) {
            view.updateProgress(transferId, bytesTransferred, totalBytes);
        }
    }

    /** Shows a short completed/failed state, then hides the progress area. Safe from any thread. */
    public void finishTransferProgress(UUID transferId, String fileName, boolean success, String message) {
        FileTransferProgressView view = this.progressView;
        if (view != null) {
            view.finishTransfer(transferId, fileName, success, message);
        }
    }

    /** Called when the local user presses Cancel on a transfer. Safe from any thread. */
    public void setTransferCancelHandler(Consumer<UUID> onCancel) {
        this.pendingCancelHandler = onCancel;
        FileTransferProgressView view = this.progressView;
        if (view != null) {
            view.setCancelHandler(onCancel);
        }
    }

    public void close() {
        if (GraphicsEnvironment.isHeadless()) {
            return;
        }
        SwingUtilities.invokeLater(this::closeOnEdt);
    }

    private void startElapsedTimer() {
        stopElapsedTimer();
        elapsedTimer = new Timer(1000, e -> {
            JLabel label = elapsedLabel;
            if (label != null) {
                long elapsedSec = Math.max(0, (System.currentTimeMillis() - sessionStartMs) / 1000L);
                label.setText(String.format("%02d:%02d", elapsedSec / 60, elapsedSec % 60));
            }
        });
        elapsedTimer.setRepeats(true);
        elapsedTimer.start();
    }

    private void stopElapsedTimer() {
        if (elapsedTimer != null) {
            elapsedTimer.stop();
            elapsedTimer = null;
        }
    }

    private void closeOnEdt() {
        stopElapsedTimer();
        progressView = null;
        elapsedLabel = null;
        JFrame current = this.frame;
        this.frame = null;
        if (current != null) {
            current.dispose();
        }
    }
}
