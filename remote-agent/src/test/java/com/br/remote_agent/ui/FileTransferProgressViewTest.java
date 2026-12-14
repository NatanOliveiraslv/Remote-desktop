package com.br.remote_agent.ui;

import org.junit.jupiter.api.Test;

import javax.swing.JFrame;
import javax.swing.JLabel;
import javax.swing.SwingUtilities;
import java.awt.BorderLayout;
import java.awt.GraphicsEnvironment;
import java.util.UUID;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicReference;

import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assumptions.assumeFalse;

class FileTransferProgressViewTest {

    // Regression test: the overlay frame is pack()ed while the progress
    // panel is hidden. Showing the panel must grow the window, otherwise
    // BorderLayout gives it ~0 height and the bar never appears.
    @Test
    void showingProgressGrowsTheOverlayWindow() throws Exception {
        assumeFalse(GraphicsEnvironment.isHeadless(), "needs a display");

        AtomicReference<JFrame> frameRef = new AtomicReference<>();
        AtomicInteger heightBefore = new AtomicInteger();
        AtomicInteger heightAfter = new AtomicInteger();
        AtomicInteger panelHeight = new AtomicInteger();

        SwingUtilities.invokeAndWait(() -> {
            JFrame frame = new JFrame("test");
            FileTransferProgressView view = new FileTransferProgressView();
            frame.getContentPane().add(new JLabel("Acesso remoto ativo"), BorderLayout.NORTH);
            frame.getContentPane().add(view, BorderLayout.CENTER);
            frame.pack();
            frame.setLocation(100, 100);
            frame.setVisible(true);
            frameRef.set(frame);
            heightBefore.set(frame.getHeight());

            view.showTransfer(UUID.randomUUID(), "arquivo.zip", 1024L * 1024L, true);

            heightAfter.set(frame.getHeight());
            panelHeight.set(view.getHeight());
        });

        try {
            assertTrue(panelHeight.get() > 0, "progress panel must have height once shown");
            assertTrue(heightAfter.get() > heightBefore.get(),
                    "window must grow to fit the progress area");
        } finally {
            SwingUtilities.invokeAndWait(() -> frameRef.get().dispose());
        }
    }
}
