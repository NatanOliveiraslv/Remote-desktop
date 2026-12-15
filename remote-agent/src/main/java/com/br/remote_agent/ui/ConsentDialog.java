package com.br.remote_agent.ui;

import java.awt.BorderLayout;
import java.awt.Component;
import java.awt.Dimension;
import java.awt.FlowLayout;
import java.awt.GraphicsEnvironment;
import java.awt.event.WindowAdapter;
import java.awt.event.WindowEvent;
import java.util.UUID;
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
 * Always-on-top consent prompt displayed on the remote host when a client
 * requests access. Visual follows the approved layout v2: avatar with the
 * requester's initial, countdown bar, Recusar / Aceitar.
 */
public final class ConsentDialog {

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

        Theme.install();
        AtomicBoolean resolved = new AtomicBoolean(false);
        int total = Math.max(5, timeoutSeconds);
        AtomicInteger remaining = new AtomicInteger(total);

        String requesterDisplay = (requestedBy != null && !requestedBy.isBlank())
                ? requestedBy
                : "Usuário desconhecido";

        JFrame frame = new JFrame("Solicitação de Acesso Remoto");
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
        titles.add(Theme.title(requesterDisplay + " quer acessar"));
        titles.add(Theme.title("este computador"));
        String shortId = sessionId != null ? sessionId.toString().substring(0, 8) : "—";
        titles.add(Theme.muted("Sessão #" + shortId));
        header.add(Theme.avatarCircle(requesterDisplay));
        header.add(titles);
        header.setAlignmentX(Component.LEFT_ALIGNMENT);
        content.add(header);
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
        JButton acceptBtn = Theme.acceptButton("Aceitar");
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
        frame.setSize(380 + insets.left + insets.right, frame.getHeight());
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
}
