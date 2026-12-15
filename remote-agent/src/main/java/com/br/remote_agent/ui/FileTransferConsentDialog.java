package com.br.remote_agent.ui;

import java.awt.BorderLayout;
import java.awt.Component;
import java.awt.Dimension;
import java.awt.FlowLayout;
import java.awt.GraphicsEnvironment;
import java.awt.event.WindowAdapter;
import java.awt.event.WindowEvent;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;

import javax.swing.BorderFactory;
import javax.swing.Box;
import javax.swing.BoxLayout;
import javax.swing.JButton;
import javax.swing.JFrame;
import javax.swing.JLabel;
import javax.swing.JPanel;
import javax.swing.JProgressBar;
import javax.swing.SwingUtilities;
import javax.swing.Timer;

/**
 * Specific consent prompt displayed on the remote PC when a client requests
 * to send a file. Visual follows the approved layout v2: file icon,
 * Arquivo/Tamanho/Salvar em rows, countdown bar, Recusar / Aceitar e baixar.
 */
public final class FileTransferConsentDialog {

    private FileTransferConsentDialog() {
    }

    public static CompletableFuture<Boolean> requestConsent(
            String fileName,
            long fileSizeBytes,
            String sha256,
            String destinationFolder,
            int timeoutSeconds) {

        CompletableFuture<Boolean> future = new CompletableFuture<>();

        if (GraphicsEnvironment.isHeadless()) {
            future.complete(false);
            return future;
        }

        SwingUtilities.invokeLater(() -> showOnEdt(
                fileName, fileSizeBytes, sha256, destinationFolder, timeoutSeconds, future));
        return future;
    }

    private static void showOnEdt(
            String fileName,
            long fileSizeBytes,
            String sha256,
            String destinationFolder,
            int timeoutSeconds,
            CompletableFuture<Boolean> future) {

        Theme.install();
        AtomicBoolean resolved = new AtomicBoolean(false);
        int total = Math.max(5, timeoutSeconds);
        AtomicInteger remaining = new AtomicInteger(total);

        JFrame frame = new JFrame("Receber Arquivo");
        frame.setDefaultCloseOperation(JFrame.DO_NOTHING_ON_CLOSE);
        frame.setAlwaysOnTop(true);
        frame.setResizable(false);
        frame.setType(JFrame.Type.UTILITY);

        JPanel content = Theme.panel();
        content.setLayout(new BoxLayout(content, BoxLayout.Y_AXIS));
        content.setBorder(BorderFactory.createEmptyBorder(22, 22, 22, 22));

        JPanel header = Theme.panel();
        header.setLayout(new FlowLayout(FlowLayout.LEFT, 12, 0));
        JPanel titles = Theme.panel();
        titles.setLayout(new BoxLayout(titles, BoxLayout.Y_AXIS));
        titles.add(Theme.title("Receber arquivo?"));
        titles.add(Theme.muted("Um arquivo foi enviado para este computador"));
        header.add(Theme.fileMark());
        header.add(titles);
        header.setAlignmentX(Component.LEFT_ALIGNMENT);
        content.add(header);
        content.add(Box.createVerticalStrut(18));

        content.add(infoRow("Arquivo", fileName));
        content.add(infoRow("Tamanho", formatBytes(fileSizeBytes)));
        content.add(infoRow("Salvar em", destinationFolder));
        if (sha256 != null && !sha256.isBlank()) {
            String shortHash = sha256.length() > 16 ? sha256.substring(0, 16) + "…" : sha256;
            JLabel hash = Theme.muted("Verificação SHA-256: " + shortHash);
            hash.setAlignmentX(Component.LEFT_ALIGNMENT);
            content.add(Box.createVerticalStrut(8));
            content.add(hash);
        }
        content.add(Box.createVerticalStrut(18));

        JProgressBar countdownBar = Theme.countdownBar(total);
        countdownBar.setAlignmentX(Component.LEFT_ALIGNMENT);
        countdownBar.setMaximumSize(new Dimension(Integer.MAX_VALUE, 6));
        content.add(countdownBar);
        content.add(Box.createVerticalStrut(8));
        JLabel timerLabel = Theme.muted("Recusa automática em " + remaining.get() + "s");
        timerLabel.setAlignmentX(Component.LEFT_ALIGNMENT);
        content.add(timerLabel);
        content.add(Box.createVerticalStrut(18));

        JButton rejectBtn = Theme.ghostButton("Recusar");
        JButton acceptBtn = Theme.acceptButton("Aceitar e baixar");
        JPanel buttons = Theme.panel();
        buttons.setLayout(new java.awt.GridLayout(1, 2, 10, 0));
        buttons.add(rejectBtn);
        buttons.add(acceptBtn);
        buttons.setAlignmentX(Component.LEFT_ALIGNMENT);
        buttons.setMaximumSize(new Dimension(Integer.MAX_VALUE, 44));
        content.add(buttons);

        frame.setContentPane(content);
        frame.pack();
        java.awt.Insets insets = frame.getInsets();
        frame.setSize(420 + insets.left + insets.right, frame.getHeight());
        frame.setLocationRelativeTo(null);

        Timer countdown = new Timer(1000, null);
        Runnable finishReject = () -> {
            if (resolved.compareAndSet(false, true)) {
                countdown.stop();
                frame.dispose();
                future.complete(false);
            }
        };

        countdown.addActionListener(e -> {
            int next = remaining.decrementAndGet();
            if (next <= 0) {
                finishReject.run();
            } else {
                timerLabel.setText("Recusa automática em " + next + "s");
                countdownBar.setValue(next);
            }
        });

        acceptBtn.addActionListener(e -> {
            if (resolved.compareAndSet(false, true)) {
                countdown.stop();
                frame.dispose();
                future.complete(true);
            }
        });

        rejectBtn.addActionListener(e -> finishReject.run());

        frame.addWindowListener(new WindowAdapter() {
            @Override
            public void windowClosing(WindowEvent e) {
                finishReject.run();
            }
        });

        countdown.start();
        frame.setVisible(true);
        frame.toFront();
        frame.requestFocus();
    }

    private static JPanel infoRow(String label, String value) {
        JPanel row = Theme.panel();
        row.setLayout(new BorderLayout(14, 0));
        row.setBorder(BorderFactory.createCompoundBorder(
                BorderFactory.createMatteBorder(0, 0, 1, 0, new java.awt.Color(34, 42, 51)),
                BorderFactory.createEmptyBorder(10, 0, 10, 0)));
        row.add(Theme.muted(label), BorderLayout.WEST);
        JLabel valueLabel = Theme.label(value != null ? value : "—");
        valueLabel.setHorizontalAlignment(javax.swing.SwingConstants.RIGHT);
        row.add(valueLabel, BorderLayout.EAST);
        row.setAlignmentX(Component.LEFT_ALIGNMENT);
        row.setMaximumSize(new Dimension(Integer.MAX_VALUE, 40));
        return row;
    }

    public static String formatBytes(long bytes) {
        if (bytes < 1024) {
            return bytes + " B";
        }
        double kb = bytes / 1024.0;
        if (kb < 1024) {
            return String.format("%.1f KB", kb);
        }
        double mb = kb / 1024.0;
        if (mb < 1024) {
            return String.format("%.1f MB", mb);
        }
        return String.format("%.2f GB", mb / 1024.0);
    }
}
