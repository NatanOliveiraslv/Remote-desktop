package com.br.remote_agent.ui;

import java.awt.BorderLayout;
import java.awt.Component;
import java.awt.Dimension;
import java.awt.FlowLayout;
import java.time.Instant;
import java.time.LocalDate;
import java.time.ZoneId;
import java.time.format.DateTimeFormatter;

import javax.swing.Box;
import javax.swing.BoxLayout;
import javax.swing.JButton;
import javax.swing.JFrame;
import javax.swing.JLabel;
import javax.swing.JPanel;
import javax.swing.SwingUtilities;
import javax.swing.Timer;

import com.br.remote_agent.config.AgentInfo;

/**
 * Main Agent window after setup (issue #9), in the approved model: computer
 * name + account, online status, "Permitir acesso remoto" switch, last
 * access, settings, and sign-out with the version in the footer. Replaces
 * the terminal window with status prints.
 */
public final class MainWindow {

    public enum Status {
        ONLINE, CONNECTING, OFFLINE, DISABLED
    }

    public interface Listener {
        void onAllowRemoteAccessChanged(boolean allow);

        void onOpenSettings();

        void onSignOut();

        void onClose();
    }

    private final JFrame frame;
    private final JLabel computerNameLabel = Theme.title("");
    private final JLabel accountLabel = Theme.muted("");
    private final JLabel statusTitle = new JLabel();
    private final JLabel statusDetail = Theme.muted("");
    private final JLabel statusDot = new JLabel("●");
    private final Theme.ToggleSwitch allowToggle;
    private final JLabel lastAccessValue = Theme.label("—");
    private final Timer connectedTimer;

    private volatile Status status = Status.OFFLINE;
    private volatile long connectedSinceMs = 0L;

    public MainWindow(boolean allowRemoteAccess, Listener listener) {
        frame = Theme.window("Remote Agent", 380);
        frame.addWindowListener(new java.awt.event.WindowAdapter() {
            @Override
            public void windowClosing(java.awt.event.WindowEvent e) {
                listener.onClose();
            }
        });

        JPanel content = Theme.panel();
        content.setLayout(new BoxLayout(content, BoxLayout.Y_AXIS));
        content.setBorder(javax.swing.BorderFactory.createEmptyBorder(22, 22, 22, 22));

        JPanel header = Theme.panel();
        header.setLayout(new FlowLayout(FlowLayout.LEFT, 12, 0));
        JPanel titles = Theme.panel();
        titles.setLayout(new BoxLayout(titles, BoxLayout.Y_AXIS));
        titles.add(computerNameLabel);
        titles.add(accountLabel);
        header.add(Theme.logoMark(Theme.LogoKind.COMPUTER));
        header.add(titles);
        header.setAlignmentX(Component.LEFT_ALIGNMENT);
        content.add(header);
        content.add(Box.createVerticalStrut(18));

        content.add(statusCard());
        content.add(Box.createVerticalStrut(8));

        allowToggle = new Theme.ToggleSwitch(allowRemoteAccess);
        allowToggle.addActionListener(e -> listener.onAllowRemoteAccessChanged(allowToggle.isSelected()));
        content.add(optionRow("Permitir acesso remoto",
                "Desligado, o computador some da sua lista.", allowToggle));

        JPanel lastAccess = Theme.panel();
        lastAccess.setLayout(new BorderLayout(14, 0));
        lastAccess.setBorder(javax.swing.BorderFactory.createCompoundBorder(
                javax.swing.BorderFactory.createMatteBorder(0, 0, 1, 0, new java.awt.Color(34, 42, 51)),
                javax.swing.BorderFactory.createEmptyBorder(12, 0, 12, 0)));
        lastAccess.add(Theme.muted("Último acesso"), BorderLayout.WEST);
        lastAccessValue.setHorizontalAlignment(javax.swing.SwingConstants.RIGHT);
        lastAccess.add(lastAccessValue, BorderLayout.EAST);
        lastAccess.setAlignmentX(Component.LEFT_ALIGNMENT);
        lastAccess.setMaximumSize(new Dimension(Integer.MAX_VALUE, 44));
        content.add(lastAccess);

        content.add(Box.createVerticalStrut(20));
        JButton settingsButton = Theme.ghostButton("Configurações");
        settingsButton.addActionListener(e -> listener.onOpenSettings());
        content.add(stretch(settingsButton));
        content.add(Box.createVerticalStrut(18));

        JPanel footer = Theme.panel();
        footer.setLayout(new BorderLayout());
        footer.add(Theme.link("Sair da conta", listener::onSignOut), BorderLayout.WEST);
        footer.add(Theme.muted("v" + AgentInfo.VERSION), BorderLayout.EAST);
        footer.setAlignmentX(Component.LEFT_ALIGNMENT);
        footer.setMaximumSize(new Dimension(Integer.MAX_VALUE, 20));
        content.add(footer);

        frame.setContentPane(content);
        Theme.fit(frame);

        connectedTimer = new Timer(30_000, e -> refreshStatusDetail());
        connectedTimer.start();
    }

    public void show() {
        SwingUtilities.invokeLater(() -> frame.setVisible(true));
    }

    public void dispose() {
        connectedTimer.stop();
        SwingUtilities.invokeLater(frame::dispose);
    }

    public void setIdentity(String computerName, String accountEmail) {
        SwingUtilities.invokeLater(() -> {
            computerNameLabel.setText(computerName == null || computerName.isBlank()
                    ? AgentInfo.defaultComputerName() : computerName);
            accountLabel.setText(accountEmail == null ? "" : accountEmail);
            Theme.refit(frame);
        });
    }

    public void setStatus(Status newStatus, long connectedSinceEpochMs) {
        this.status = newStatus;
        this.connectedSinceMs = connectedSinceEpochMs;
        SwingUtilities.invokeLater(this::refreshStatusDetail);
    }

    public void setAllowRemoteAccess(boolean allow) {
        SwingUtilities.invokeLater(() -> allowToggle.setSelected(allow));
    }

    public void setLastAccess(String requestedBy, long atEpochMs) {
        SwingUtilities.invokeLater(() -> {
            lastAccessValue.setText(formatLastAccess(requestedBy, atEpochMs));
            Theme.refit(frame);
        });
    }

    private JPanel statusCard() {
        JPanel card = new JPanel(new FlowLayout(FlowLayout.LEFT, 10, 0));
        card.setBackground(Theme.SURFACE);
        card.setBorder(javax.swing.BorderFactory.createCompoundBorder(
                javax.swing.BorderFactory.createLineBorder(Theme.BORDER, 1),
                javax.swing.BorderFactory.createEmptyBorder(12, 14, 12, 14)));
        statusDot.setFont(new java.awt.Font("SansSerif", java.awt.Font.BOLD, 12));
        statusTitle.setForeground(Theme.TEXT);
        statusTitle.setFont(Theme.FONT_BOLD);
        JPanel lines = new JPanel();
        lines.setLayout(new BoxLayout(lines, BoxLayout.Y_AXIS));
        lines.setBackground(Theme.SURFACE);
        lines.add(statusTitle);
        lines.add(statusDetail);
        card.add(statusDot);
        card.add(lines);
        card.setAlignmentX(Component.LEFT_ALIGNMENT);
        card.setMaximumSize(new Dimension(Integer.MAX_VALUE, 64));
        return card;
    }

    private JPanel optionRow(String title, String description, Component control) {
        JPanel row = Theme.panel();
        row.setLayout(new BorderLayout(14, 0));
        row.setBorder(javax.swing.BorderFactory.createCompoundBorder(
                javax.swing.BorderFactory.createMatteBorder(0, 0, 1, 0, new java.awt.Color(34, 42, 51)),
                javax.swing.BorderFactory.createEmptyBorder(12, 0, 12, 0)));
        JPanel lines = Theme.panel();
        lines.setLayout(new BoxLayout(lines, BoxLayout.Y_AXIS));
        JLabel titleLabel = Theme.label(title);
        titleLabel.setFont(Theme.FONT_BOLD);
        lines.add(titleLabel);
        lines.add(Theme.muted(description));
        row.add(lines, BorderLayout.CENTER);
        row.add(control, BorderLayout.EAST);
        row.setAlignmentX(Component.LEFT_ALIGNMENT);
        row.setMaximumSize(new Dimension(Integer.MAX_VALUE, 64));
        return row;
    }

    private void refreshStatusDetail() {
        switch (status) {
            case ONLINE -> {
                statusDot.setForeground(Theme.SUCCESS);
                statusTitle.setText("Online · pronto para receber acesso");
                statusDetail.setText(connectedSinceMs > 0
                        ? "Conectado há " + formatDuration(System.currentTimeMillis() - connectedSinceMs)
                        : "Conectado");
            }
            case CONNECTING -> {
                statusDot.setForeground(Theme.WARN);
                statusTitle.setText("Conectando…");
                statusDetail.setText("Tentando falar com o servidor");
            }
            case OFFLINE -> {
                statusDot.setForeground(Theme.DANGER);
                statusTitle.setText("Offline");
                statusDetail.setText("Sem conexão — tentando reconectar");
            }
            case DISABLED -> {
                statusDot.setForeground(Theme.MUTED);
                statusTitle.setText("Acesso remoto desativado");
                statusDetail.setText("Ligue o interruptor para voltar a aparecer na lista");
            }
        }
        Theme.refit(frame);
    }

    static String formatDuration(long ms) {
        long minutes = Math.max(0, ms / 60_000L);
        if (minutes < 1) {
            return "menos de 1min";
        }
        if (minutes < 60) {
            return minutes + "min";
        }
        return (minutes / 60) + "h " + (minutes % 60) + "min";
    }

    static String formatLastAccess(String requestedBy, long atEpochMs) {
        if (atEpochMs <= 0) {
            return "—";
        }
        ZoneId zone = ZoneId.systemDefault();
        LocalDate date = Instant.ofEpochMilli(atEpochMs).atZone(zone).toLocalDate();
        String time = DateTimeFormatter.ofPattern("HH:mm").format(
                Instant.ofEpochMilli(atEpochMs).atZone(zone));
        String day;
        if (date.equals(LocalDate.now(zone))) {
            day = "hoje";
        } else if (date.equals(LocalDate.now(zone).minusDays(1))) {
            day = "ontem";
        } else {
            day = DateTimeFormatter.ofPattern("dd/MM/yyyy").format(date);
        }
        String who = requestedBy == null || requestedBy.isBlank() ? "" : " · " + requestedBy;
        return day + ", " + time + who;
    }

    private static Component stretch(javax.swing.JComponent component) {
        component.setAlignmentX(Component.LEFT_ALIGNMENT);
        component.setMaximumSize(new Dimension(Integer.MAX_VALUE, component.getPreferredSize().height));
        return component;
    }
}
