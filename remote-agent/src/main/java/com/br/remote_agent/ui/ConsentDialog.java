package com.br.remote_agent.ui;

import java.awt.BorderLayout;
import java.awt.Color;
import java.awt.Dimension;
import java.awt.FlowLayout;
import java.awt.Font;
import java.awt.GraphicsEnvironment;
import java.awt.GridBagConstraints;
import java.awt.GridBagLayout;
import java.awt.Insets;
import java.awt.event.WindowAdapter;
import java.awt.event.WindowEvent;
import java.util.UUID;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;

import javax.swing.BorderFactory;
import javax.swing.JButton;
import javax.swing.JFrame;
import javax.swing.JLabel;
import javax.swing.JPanel;
import javax.swing.SwingConstants;
import javax.swing.SwingUtilities;
import javax.swing.Timer;

/**
 * Always-on-top consent prompt displayed on the remote host when a client requests access.
 */
public final class ConsentDialog {

    private static final Color BG = new Color(18, 22, 27);
    private static final Color SURFACE = new Color(28, 34, 42);
    private static final Color BORDER = new Color(54, 64, 77);
    private static final Color TEXT = new Color(236, 240, 244);
    private static final Color MUTED = new Color(154, 166, 178);
    private static final Color ACCEPT_BG = new Color(34, 150, 96);
    private static final Color REJECT_BG = new Color(185, 58, 58);

    private ConsentDialog() {
    }

    /**
     * Prompts the local user to accept or reject the incoming remote session.
     * Completes with {@code true} if accepted, or {@code false} on rejection / timeout / headless.
     */
    public static CompletableFuture<Boolean> requestConsent(
            String requestedBy,
            UUID sessionId,
            int timeoutSeconds) {

        CompletableFuture<Boolean> future = new CompletableFuture<>();

        if (GraphicsEnvironment.isHeadless()) {
            future.complete(false);
            return future;
        }

        SwingUtilities.invokeLater(() -> showOnEdt(requestedBy, sessionId, timeoutSeconds, future));
        return future;
    }

    private static void showOnEdt(
            String requestedBy,
            UUID sessionId,
            int timeoutSeconds,
            CompletableFuture<Boolean> future) {

        AtomicBoolean resolved = new AtomicBoolean(false);
        AtomicInteger remaining = new AtomicInteger(Math.max(5, timeoutSeconds));

        JFrame frame = new JFrame("Solicitação de Acesso Remoto");
        frame.setDefaultCloseOperation(JFrame.DO_NOTHING_ON_CLOSE);
        frame.setAlwaysOnTop(true);
        frame.setResizable(false);
        frame.setType(JFrame.Type.UTILITY);

        JPanel root = new JPanel(new BorderLayout(14, 14));
        root.setBackground(BG);
        root.setBorder(BorderFactory.createCompoundBorder(
                BorderFactory.createLineBorder(BORDER, 1),
                BorderFactory.createEmptyBorder(18, 20, 18, 20)));

        JLabel title = new JLabel("Pedido de Acesso Remoto");
        title.setForeground(TEXT);
        title.setFont(new Font("SansSerif", Font.BOLD, 16));

        JPanel infoCard = new JPanel(new GridBagLayout());
        infoCard.setBackground(SURFACE);
        infoCard.setBorder(BorderFactory.createCompoundBorder(
                BorderFactory.createLineBorder(BORDER, 1),
                BorderFactory.createEmptyBorder(12, 14, 12, 14)));

        GridBagConstraints gbc = new GridBagConstraints();
        gbc.gridx = 0;
        gbc.gridy = 0;
        gbc.anchor = GridBagConstraints.WEST;
        gbc.insets = new Insets(2, 0, 2, 0);
        gbc.fill = GridBagConstraints.HORIZONTAL;
        gbc.weightx = 1.0;

        String requesterDisplay = (requestedBy != null && !requestedBy.isBlank())
                ? requestedBy
                : "Usuário desconhecido";

        JLabel requesterLabel = new JLabel("Solicitante: " + requesterDisplay);
        requesterLabel.setForeground(TEXT);
        requesterLabel.setFont(new Font("SansSerif", Font.PLAIN, 14));
        infoCard.add(requesterLabel, gbc);

        gbc.gridy++;
        String shortId = sessionId != null ? sessionId.toString().substring(0, 8) : "—";
        JLabel sessionLabel = new JLabel("Sessão: #" + shortId);
        sessionLabel.setForeground(MUTED);
        sessionLabel.setFont(new Font("Monospaced", Font.PLAIN, 12));
        infoCard.add(sessionLabel, gbc);

        gbc.gridy++;
        JLabel timerLabel = new JLabel("Tempo restante: " + remaining.get() + "s", SwingConstants.LEFT);
        timerLabel.setForeground(new Color(90, 169, 255));
        timerLabel.setFont(new Font("SansSerif", Font.BOLD, 13));
        gbc.insets = new Insets(8, 0, 0, 0);
        infoCard.add(timerLabel, gbc);

        JButton acceptBtn = createButton("Aceitar", ACCEPT_BG);
        JButton rejectBtn = createButton("Recusar", REJECT_BG);

        JPanel buttons = new JPanel(new FlowLayout(FlowLayout.RIGHT, 10, 0));
        buttons.setBackground(BG);
        buttons.add(rejectBtn);
        buttons.add(acceptBtn);

        root.add(title, BorderLayout.NORTH);
        root.add(infoCard, BorderLayout.CENTER);
        root.add(buttons, BorderLayout.SOUTH);

        frame.setContentPane(root);
        frame.setPreferredSize(new Dimension(420, 225));
        frame.pack();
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
                timerLabel.setText("Tempo restante: " + next + "s");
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

    private static JButton createButton(String text, Color background) {
        JButton button = new JButton(text);
        button.setBackground(background);
        button.setForeground(Color.WHITE);
        button.setFocusPainted(false);
        button.setBorderPainted(false);
        button.setOpaque(true);
        button.setFont(new Font("SansSerif", Font.BOLD, 13));
        button.setPreferredSize(new Dimension(110, 36));
        return button;
    }
}
