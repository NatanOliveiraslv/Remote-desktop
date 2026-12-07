package com.br.remote_agent.ui;

import java.awt.Color;
import java.awt.Dimension;
import java.awt.FlowLayout;
import java.awt.Font;
import java.awt.GraphicsEnvironment;
import java.awt.Rectangle;
import java.nio.file.Path;
import java.util.function.Consumer;

import javax.swing.BorderFactory;
import javax.swing.JButton;
import javax.swing.JFileChooser;
import javax.swing.JFrame;
import javax.swing.JLabel;
import javax.swing.JPanel;
import javax.swing.SwingUtilities;

/**
 * Permanent always-on-top indicator shown on the remote PC while a session is active,
 * allowing the local user to terminate the remote session immediately.
 */
public final class ActiveSessionOverlay {

    private static final Color BG = new Color(18, 22, 27);
    private static final Color BORDER = new Color(54, 64, 77);
    private static final Color ONLINE_DOT = new Color(61, 220, 151);
    private static final Color TEXT = new Color(236, 240, 244);
    private static final Color DANGER_BG = new Color(195, 55, 55);
    private static final Color SEND_BG = new Color(45, 110, 190);

    private volatile JFrame frame;

    public void show(String requestedBy, Runnable onTerminate) {
        show(requestedBy, onTerminate, null);
    }

    public void show(String requestedBy, Runnable onTerminate, Consumer<Path> onSendFile) {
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

            JPanel panel = new JPanel(new FlowLayout(FlowLayout.LEFT, 10, 6));
            panel.setBackground(BG);
            panel.setBorder(BorderFactory.createCompoundBorder(
                    BorderFactory.createLineBorder(BORDER, 1),
                    BorderFactory.createEmptyBorder(4, 10, 4, 8)));

            JLabel dot = new JLabel("●");
            dot.setForeground(ONLINE_DOT);
            dot.setFont(new Font("SansSerif", Font.BOLD, 12));

            String labelText = (requestedBy != null && !requestedBy.isBlank())
                    ? "Acesso remoto: " + requestedBy
                    : "Acesso remoto ativo";
            JLabel statusLabel = new JLabel(labelText);
            statusLabel.setForeground(TEXT);
            statusLabel.setFont(new Font("SansSerif", Font.BOLD, 12));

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

            panel.add(dot);
            panel.add(statusLabel);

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
                panel.add(sendFileButton);
            }

            panel.add(stopButton);

            overlay.setContentPane(panel);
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
            overlay.setVisible(true);
        });
    }

    public void close() {
        if (GraphicsEnvironment.isHeadless()) {
            return;
        }
        SwingUtilities.invokeLater(this::closeOnEdt);
    }

    private void closeOnEdt() {
        JFrame current = this.frame;
        this.frame = null;
        if (current != null) {
            current.dispose();
        }
    }
}
