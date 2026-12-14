package org.handover.android

import android.app.AlertDialog
import android.content.Intent
import android.graphics.Color
import android.view.View
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast

internal fun MainActivity.buildPresentationPage(): View = remoteSessionPage(true)

internal fun MainActivity.buildRemoteInputPage(): View = remoteSessionPage(false)

private fun MainActivity.remoteSessionPage(presentation: Boolean): View = featurePage(
    if (presentation) "Presentation remote" else "Remote desktop",
    if (presentation) {
        "Slides and pointer controls with an optional screen preview."
    } else {
        "View and control your Linux desktop from your phone."
    },
    panel(
        sectionTitle("Screen sharing"),
        TextView(this).apply {
            text = "Choose the screen and approve the session on your computer. Allow control there when you want to use the keyboard or touchpad."
            textSize = 15f
            setTextColor(palette.onSurfaceVariant)
        },
        primary(
            Button(this).apply {
                text = if (presentation) "Start presentation remote" else "Connect to desktop"
                setOnClickListener {
                    startActivity(
                        Intent(this@remoteSessionPage, RemoteDesktopViewerActivity::class.java)
                            .putExtra("presentation", presentation),
                    )
                }
            },
        ),
    ),
)

internal fun MainActivity.buildRemoteDesktopPage(): View {
    val activity = this
    val browsePath = EditText(this).apply {
        hint = "Path relative to Linux home, or ."
        setSingleLine(true)
        setText(".")
    }
    val commandName = EditText(this).apply {
        hint = "Allowlisted command name"
        setSingleLine(true)
    }
    remoteResult = TextView(this).apply {
        text = "Results appear here after the daemon replies."
        setTextColor(palette.onSurfaceVariant)
    }
    return featurePage(
        "Files & commands",
        "Browse the Linux home directory or run a configured command.",
        panel(
            sectionTitle("Phone files shared with Linux"),
            TextView(this).apply {
                sharedFolderStatus = this
                refreshSharedFolderStatus()
                setTextColor(palette.onSurfaceVariant)
            },
            secondary(
                Button(this).apply {
                    text = "Share all phone storage"
                    setOnClickListener { shareAllPhoneFiles() }
                },
            ),
            TextView(this).apply {
                text = "Includes Downloads, photos, documents, and mounted storage. Android keeps other apps' private files and protected system files inaccessible."
                setTextColor(palette.onSurfaceVariant)
            },
            secondary(
                Button(this).apply {
                    text = "Share one folder instead"
                    setOnClickListener { chooseSharedFolder() }
                },
            ),
            secondary(
                Button(this).apply {
                    text = "Stop sharing"
                    setOnClickListener {
                        stopSharingFolder()
                        Toast.makeText(activity, "File sharing stopped", Toast.LENGTH_SHORT).show()
                    }
                },
            ),
        ),
        panel(
            sectionTitle("Browse Linux files"),
            browsePath,
            LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                addView(
                    secondary(
                        Button(activity).apply {
                            text = "List"
                            setOnClickListener {
                                if (!HandoverForegroundService.browseLinux(browsePath.text.toString())) {
                                    remoteResult.text = "Directory request was not accepted"
                                }
                            }
                        },
                    ),
                    LinearLayout.LayoutParams(0, -2, 1f),
                )
                addView(
                    secondary(
                        Button(activity).apply {
                            text = "Up"
                            setOnClickListener {
                                val current = browsePath.text.toString()
                                browsePath.setText(
                                    current.substringBeforeLast('/', missingDelimiterValue = ".")
                                        .ifEmpty { "." },
                                )
                            }
                        },
                    ),
                    LinearLayout.LayoutParams(0, -2, 1f),
                )
            },
            remoteResult,
        ),
        panel(
            sectionTitle("Laptop power"),
            *listOf("Sleep" to "sleep", "Power off" to "power-off").map { (label, command) ->
                secondary(Button(this).apply {
                    text = label
                    setOnClickListener {
                        AlertDialog.Builder(activity)
                            .setTitle("$label laptop?")
                            .setMessage(if (command == "power-off")
                                "Save your work on the laptop first. This overrides apps blocking power off and disconnects Handover."
                            else "This overrides apps keeping the laptop awake. Handover disconnects until the laptop wakes.")
                            .setNegativeButton("Cancel", null)
                            .setPositiveButton(label) { _, _ ->
                                remoteResult.text = if (HandoverForegroundService.runLinuxCommand(command))
                                    "$label request queued. The laptop may disconnect before replying."
                                else "Connect to your laptop first"
                            }
                            .show()
                    }
                })
            }.toTypedArray(),
        ),
        panel(
            sectionTitle("Configured commands"),
            commandName,
            secondary(
                Button(this).apply {
                    text = "List commands"
                    setOnClickListener {
                        if (!HandoverForegroundService.requestLinuxCommands()) {
                            remoteResult.text = "Command list request was not accepted"
                        }
                    }
                },
            ),
            secondary(
                Button(this).apply {
                    text = "Run command"
                    setOnClickListener {
                        if (!HandoverForegroundService.runLinuxCommand(commandName.text.toString())) {
                            remoteResult.text = "Remote command request was not accepted"
                        }
                    }
                },
            ),
        ),
    )
}

internal fun MainActivity.buildPhoneScreenPage(): View {
    val session = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
    screenSection = session
    return featurePage(
        "Phone screen",
        "View this phone on your paired Linux computer.",
        session,
        panel(
            sectionTitle("Remote control"),
            description("Enable Handover remote control in Android accessibility settings to allow taps and swipes. You approve control separately each time you share."),
            actionButton("Accessibility settings") {
                startActivity(Intent(android.provider.Settings.ACTION_ACCESSIBILITY_SETTINGS))
            },
        ),
        panel(
            sectionTitle("Keyboard"),
            description("To type from Linux, enable Handover remote keyboard, then select it as your keyboard."),
            actionButton("Set up remote keyboard") {
                startActivity(Intent(android.provider.Settings.ACTION_INPUT_METHOD_SETTINGS))
            },
            actionButton("Select keyboard") {
                getSystemService(android.view.inputmethod.InputMethodManager::class.java).showInputMethodPicker()
            },
        ),
    )
}

internal fun MainActivity.refreshScreenSection() {
    val section = screenSection ?: return
    section.removeAllViews()
    val id = RemoteDesktopCapture.currentId()
    val manager = getSystemService(android.app.NotificationManager::class.java)
    val card = when {
        id != null && RemoteDesktopCapture.reviewId() == id -> panel(
            sectionTitle("Screen sharing request"),
            description("Your paired desktop wants to see your screen."),
            actionButton("Review request", primary = true) {
                startActivity(RemoteDesktopCapture.reviewIntent(this, id))
            },
            actionButton("Decline") { RemoteDesktopCapture.cancel(id) },
        )
        id != null -> panel(
            sectionTitle("Screen sharing"),
            description("You approved a screen sharing session with your paired desktop."),
            actionButton("Stop sharing", primary = true) { RemoteDesktopCapture.cancel(id) },
        )
        !manager.areNotificationsEnabled() -> panel(
            sectionTitle("Allow sharing requests"),
            description("Enable Handover notifications to receive screen sharing requests from Linux."),
            actionButton("Notification settings", primary = true) {
                startActivity(Intent(android.provider.Settings.ACTION_APP_NOTIFICATION_SETTINGS)
                    .putExtra(android.provider.Settings.EXTRA_APP_PACKAGE, packageName))
            },
        )
        else -> panel(
            sectionTitle("Start from Linux"),
            description("In Handover Control, open Phone and choose View phone screen. Keep this phone unlocked. Review the request here or from the notification."),
        )
    }
    section.addView(card, LinearLayout.LayoutParams(-1, -2))
}
