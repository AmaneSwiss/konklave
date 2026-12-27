# Messages in German

What Konklave says to the human, except for the fixed texts of the window (`ui/lang/`). One section per
text, `{name}` is filled in by the program. Keys and variables are the same in all languages.

## agent.bad_name
Der Name darf nur a–z, 0–9 und - enthalten, höchstens 24 Zeichen.

## agent.reserved
Der Name {name} ist vergeben.

## agent.exists
{name} gibt es schon.

## agent.unknown
{name} gibt es nicht.

## agent.down
{name} läuft nicht. Starte den Agenten neu.

## agent.leaving
{name} verlässt gerade den Raum.

## agent.not_created
Der Agent liess sich nicht anlegen.

## agent.lost
Der Harness hat sich beendet.

## turn.removed
Agent entfernt

## turn.restarted
Neu gestartet

## writer.read_only
{name} hat nur Leserechte. Ändere zuerst seine Rechte.

## writer.busy
{name} arbeitet gerade mit Schreibrecht. Warte oder halte {name} an.

## advisor.nested
{name} arbeitet selbst für {lead} und kann deshalb nicht auch noch beraten.

## advisor.count
Ein Berater hat 1 bis {max} Helfer.

## session.fresh
Neue Sitzung: {name} kennt das bisherige Gespräch nicht mehr.

## program.switched
Anbieter gewechselt: {name} läuft jetzt mit {program}, in einer neuen Sitzung.

## color.unknown
Diese Farbe gibt es nicht.

## input.empty
Die Nachricht ist leer.

## waiting.gone
Diese Nachricht wartet nicht mehr.

## waiting.halted
Alles ist angehalten. Wähle zuerst «Weiter».

## waiting.approval
{name} wartet auf eine Freigabe. Beantworte zuerst diese.

## waiting.withdrawn
Die letzte Nachricht im laufenden Turn hat {name} nicht erreicht, und du hast sie gelöscht.

## round.nobody
Wähle mindestens ein Modell aus.

## roles.too_many
Es sind höchstens {max} eigene Rollen möglich.

## roles.bad_name
Eine Rolle braucht einen Namen mit höchstens {max} Zeichen, ohne Klammern, Komma und Doppelpunkt.

## roles.bad_text
Eine Rolle braucht eine Beschreibung mit höchstens {max} Zeichen.

## roles.twice
Die Rolle «{name}» gibt es schon.

## settings.replies
Modelle können einander höchstens {max}-mal antworten.

## approval.closing
{name} beendet sich gerade. Die Freigabe erledigt sich damit.

## approval.closed
Diese Freigabe ist nicht mehr offen.

## choice.rejected
Auswahl nicht übernommen: {reason}

## limit.reached
Das Kontingent ist erschöpft. Wartende Nachrichten bleiben liegen, bis du auf «Weiter» klickst.

## budget.spent
Angehalten: Die Modelle haben sich zu dieser Aufgabe {limit}-mal geweckt oder in laufende Antworten geschrieben, ohne dass du etwas eingegeben hast. Mit «Weiter» gibst du ihnen ein neues Budget.

## request.cancelled
{name} hat Nr. {id} abgebrochen.

## provider.bad_id
Die Kennung des Anbieters darf nur a–z, 0–9 und - enthalten.

## server.bad_name
Der Name des MCP-Servers darf nur a–z, 0–9 und - enthalten und nicht konklave heissen.

## server.no_target
Ein MCP-Server braucht entweder einen Befehl oder eine Adresse.

## server.secret
Gib für {name} nur den Namen an. Den Wert liest Konklave aus der Umgebung.

## server.from_environment
{name} aus deiner Umgebung

## server.token
Token aus {name}

## server.users
Für: {names}

## server.everyone
alle Modelle

## server.unknown
Diesen Server gibt es nicht.

## address.credentials
In der Adresse darf kein Zugang stehen.

## address.invalid
«{url}» ist keine Adresse mit http:// oder https://.

## key.invalid
Der Schlüssel darf keine Leerzeichen und Sonderzeichen ausserhalb von ASCII enthalten.

## endpoint.not_saved
Adresse und Schlüssel wurden nicht gespeichert: {error}

## variable.invalid
Gib den Namen einer Umgebungsvariable an, zum Beispiel DEEPSEEK_API_KEY, nicht den Schlüssel selbst. Erlaubt sind Buchstaben, Ziffern und Unterstriche (_), am Anfang keine Ziffer.

## relations.both
{agent} kann für {other} nicht zugleich Ko- und Sub-Agent sein.

## relations.everyone
alle

## relations.cycle
Aufträge liefen im Kreis: {cycle}.

## image.missing
Das Bild {id} gibt es nicht.

## image.no_image
Das ist kein Bild im Format PNG, JPEG, WebP oder GIF.

## image.too_big
Das Bild ist grösser als {size} MB.

## image.not_saved
Das Bild liess sich nicht speichern.

## image.damaged
Die Bilddaten sind beschädigt.

## file.missing
«{file}» gibt es nicht.

## file.unreadable
«{file}» ist nicht lesbar.

## file.outside
«{file}» liegt weder im Projekt noch im gemeinsamen Ordner. Meinst du das Bild aus deinem letzten Werkzeug, dann nimm «last». Sonst lege es zuerst nach {shared}.

## settings.wakes
Die Zahl der Weckvorgänge muss zwischen 1 und 500 liegen.

## settings.depth
Die Zahl der Stufen muss zwischen 1 und 100 liegen.

## settings.not_saved
Nicht gespeichert: {error}

## harness.unknown
Unbekannter Harness «{name}». Möglich: {known}.

## harness.no_endpoint
{name} kann keinen eigenen Endpunkt nutzen.

## effort.fixed
Bei {model} ist der Denkaufwand nicht wählbar.

## effort.unknown
{model} kennt «{effort}» nicht, nur {known}.

## effort.invalid
Der Denkaufwand «{effort}» gilt für dieses Modell nicht.

## effort.abacus
Abacus.AI kennt keinen eigenen Denkaufwand. Wähle stattdessen ein Modell mit «High» oder «XHigh» im Namen.

## model.unknown
{program} kennt das Modell «{model}» nicht.

## model.gone
Das Modell gibt es nicht.

## hub.closing
Der Hub wird gerade beendet.

## hub.bad_command
Unverständlicher Befehl: {error}

## program.missing
«{program}» liess sich nicht finden. Ist es installiert?

## program.not_started
«{program}» liess sich nicht starten. Ist es installiert?

## program.exited
{program} hat sich beendet ({reason})

## program.silent
Das Programm antwortet nicht.

## program.no_models
Keine Antwort auf die Frage nach Modellen

## program.start_timeout
{program} antwortet beim Start nicht

## program.closed_output
Ausgabe geschlossen

## program.unknown_error
Unbekannter Fehler

## program.resume_failed
Die frühere Sitzung lässt sich nicht fortsetzen

## program.no_thread
{program} nannte keine Thread-Kennung

## program.no_approvals
Codex lässt Freigaben nicht vom Menschen entscheiden. So startet Konklave ihn nicht.

## codex.network
Netzwerk: {host} ({protocol})

## codex.until_turn_end
Gilt bis zum Ende dieses Turns.

## codex.form_declined
Ein MCP-Server verlangt Angaben, Konklave hat abgelehnt. {question}

## codex.without_turn
Ohne laufenden Turn abgelehnt: {title}. {detail}

## codex.rerouted
OpenAI hat diesen Turn von {from} auf {to} umgeleitet.

## codex.retry
Codex versucht es erneut: {reason}

## codex.trouble
Störung

## codex.answer_next
Antworte mit deiner nächsten Nachricht.

## action.server
MCP-Server

## label.folder
Ordner: {value}

## label.address
Adresse: {value}

## label.real_path
Wirklicher Ort: {value}

## label.protected
Geschützte Datei: {value}

## endpoint.silent
{url} antwortet nicht. Läuft der Dienst dort?

## endpoint.denied
{url} lehnt den Zugang ab. Stimmt der Schlüssel?

## endpoint.no_models
{url} nennt keine Modelle: {reason}

## endpoint.no_list
Die Liste ist leer.

## template.claude
Anthropic, über dein Claude-Konto

## template.codex
OpenAI, über dein ChatGPT-Konto

## template.abacus
Gemini, Kimi, Grok, Qwen, DeepSeek und mehr, bezahlt mit Credits

## template.deepseek
Direkt bei DeepSeek, mit eigenem API-Schlüssel

## template.openrouter
Viele Anbieter über einen API-Schlüssel

## template.strata
Eigener Server im Heimnetz. Nach einer Pause lädt er das Modell erst

## template.local
Lokale Modelle, kostenlos

## template.custom.label
Eigener Endpunkt

## template.custom
Alles, was die OpenAI-Schnittstelle spricht

## template.sim.label
Simulation

## template.sim
Zum Ausprobieren, ohne KI und ohne Kosten

## template.needs_abacus
Dafür braucht es die Abacus-CLI: «{program}» fehlt.

## template.not_installed
Nicht installiert: «{program}» fehlt.

## template.blender
Blender muss laufen und das Add-on «MCP for Blender» verbunden sein

## template.blender.missing
«uvx» fehlt. Installiere uv oder «mcp-for-blender».

## template.browser
Playwright: Seiten öffnen, bedienen und fotografieren

## template.browser.missing
«npx» fehlt. Installiere Node.js.

## template.server.label
Eigener Server

## template.server
Befehl oder Adresse selbst angeben

## sim.model
Erfundenes Modell ohne Kontingent

## sim.unknown
Die Simulation kennt «{model}» nicht.

## sim.echo
Du sagtest: {text}

## sim.addendum
Nachtrag erhalten: {text}

## sim.allowed
Erlaubt, ausgeführt.

## sim.denied
Abgelehnt, nichts getan.

## sim.view
Hier ist die Ansicht.

## sim.server
Ein Sprachserver liest {seconds} Sekunden lang ein.

## sim.writes
Ich darf schreiben.

## sim.reads
Ich darf nur lesen.

## sim.sentence
{n}. Satz

## sim.crash
absichtlich abgestürzt

## sim.limit
Kontingent aufgebraucht (simuliert), wieder verfügbar in {seconds} s

## start.running
Konklave läuft: {url}

## start.stop_hint
Beenden mit Strg+C. Die Adresse enthält den Zugang, gib sie nicht weiter.

## start.stopping
Beende die Modelle …

## start.no_browser
Kein Browser gefunden. Öffne die Adresse oben selbst.

## start.no_project
Projektordner {path} nicht gefunden

## start.no_folder
{path} ist kein Ordner

## start.port_taken
Port belegt

## start.no_home
Kein Benutzerordner gefunden

## start.room_taken
Für {path} läuft Konklave schon

## update.loading
Neue Version {tag} wird geladen …

## update.done
Aktualisiert auf {tag}.

## update.failed
Aktualisierung nicht möglich, die bisherige Version startet: {error}

## update.checksum
Die Prüfsumme stimmt nicht.

## update.no_start
Das neue Programm startet hier nicht.

## chat.in_use
Auf diesem Chat arbeitet gerade {name}. «Neue Sitzung» im Menü der Spalte löst ihn davon.

## chat.unknown
Diesen Chat gibt es nicht mehr.

## chat.imported
Importierter Chat «{title}», {program}

## room.unknown
Diesen Raum gibt es nicht mehr.

## room.current
Dieses Fenster zeigt diesen Raum gerade. Lösche ihn aus einem anderen Raum heraus.

## room.running
Dieser Raum läuft gerade. Öffne ihn und lösche den Chat dort.

## room.running_clear
Dieser Raum läuft gerade. Öffne ihn und leere ihn dort.

## room.not_created
Der Ordner {path} liess sich nicht anlegen: {reason}

## room.no_path
Gib den ganzen Pfad des Ordners an, zum Beispiel ~/projekte/neu.

## chat.timeout
Das Programm nennt seine Chats nicht.

## tree.old_git
Git ab Version 2.40 ist nötig, gefunden: {version}

## tree.no_repository
Der Projektordner gehört zu keinem Git-Repository.

## tree.not_collected
Die Änderungen in der eigenen Kopie waren nicht lesbar: {reason}

## changes.settled
Über diese Änderungen ist schon entschieden.

## changes.busy
{name} schreibt gerade im Projekt. Übernimm die Änderungen danach.

## changes.conflict
Nichts übernommen: Dieselben Stellen wurden im Projekt inzwischen geändert, in {files}.

## changes.failed
Nichts übernommen: {reason}

## changes.no_diff
Der Diff ist nicht mehr vorhanden.

## program.shell_open
Shell-Befehle, die deine Einstellungen von Claude Code erlauben, laufen auch ohne Schreibrecht ohne Rückfrage: {reason}

## start.reopened
Konklave läuft für dieses Projekt schon. Das Fenster ist wieder offen.

## start.background
Konklave läuft im Hintergrund weiter. Ein neuer Start öffnet das Fenster, «konklave --stop» beendet es.

## start.background_failed
Konklave liess sich nicht im Hintergrund starten. Näheres steht in {log}

## start.not_running
Für dieses Projekt läuft kein Konklave.

## tray.open
Fenster öffnen

## tray.center
Fenster in die Bildschirmmitte holen

## tray.folder
Projektordner öffnen

## tray.autostart
Beim Anmelden starten

## tray.check_update
Nach Updates suchen

## tray.install
Auf {tag} aktualisieren und neu starten

## tray.restart
Neu starten

## update.checking
Suche nach einer neueren Version …

## update.current
Konklave ist aktuell (Version {version}).

## update.newer
Die neuere Version {tag} ist da.

## update.unnumbered
Die neuste Version ist {tag}. Dieses Programm ist ein Entwicklungsbau und bleibt darum, wie es ist. Mit build.sh oder cargo build --release entsteht eines, das sich aktualisiert.

## update.check_failed
Die neuste Version liess sich nicht abfragen: {error}

## tray.quit
Konklave beenden

## start.stopped
Konklave ist beendet.

## start.no_answer
Das laufende Konklave antwortet nicht.

## autostart.failed
Der Autostart liess sich nicht ändern: {reason}

## autostart.bad_path
Der Pfad enthält Zeichen, die im Autostart nicht gehen.

## template.antigravity
Google, über dein Google-Konto: Gemini und weitere

## template.opencode
Was du in opencode eingerichtet hast: eigene Endpunkte, freie Modelle und weitere

## program.refused
{program} hat die Antwort verweigert.

## account.failed
Anmeldung nicht abgeschlossen: {reason}

## account.closed
Das Fenster wurde geschlossen, und niemand ist angemeldet.

## account.terminal
Diese Anmeldung braucht ein Terminal. Starte dort: {command}

## account.timeout
Die Anmeldung dauerte zu lange. Versuche es noch einmal.

## account.unclear
Unklar, ob jemand angemeldet ist: {reason}

## sim.written
Geschrieben: {path}

## pause.closed
Nr. {id} ist schon abgeschlossen.

## pause.already
Nr. {id} ist schon pausiert.

## pause.unreachable
{name} kann in der laufenden Antwort gerade keinen Hinweis lesen, etwa weil es auf deine Freigabe wartet. Versuch es gleich noch einmal oder halte das Modell an.

## pause.spent
{name} wurde nicht gefragt: Die Weckvorgänge sind aufgebraucht.

## pause.asked
{name} wurde gebeten, Nr. {id} an einer sicheren Stelle anzuhalten.

## pause.resting
Nr. {id} ruht.

## pause.missed
Die Pause für Nr. {id} kam zu spät: Die Antwort war schon am Ende. Sie gilt als Ergebnis.

## pause.rests
Nr. {id} ruht an einer sicheren Stelle. Nummer, Dateien und Fortschritt bleiben erhalten, bis der Auftrag fortgesetzt wird.

## pause.waits
Nr. {id} ist nicht fertig: Das Modell wartet auf einen bestellten Weckruf oder eine Entscheidung und macht dann weiter.

## pause.starved
Nr. {id} ruht, weil mittendrin das Kontingent ausging. Der Auftrag bleibt bei diesem Modell und geht dort weiter, sobald das Kontingent wieder verfügbar ist.

## resume.down
{name} läuft nicht, also kann der Auftrag dort nicht weitergehen.

## resume.no_relation
{name} nimmt keine Aufträge mehr von {client} an.

## resume.read_only
{name} darf keine Dateien mehr ändern, und dieser Auftrag braucht das.

## resume.writer
Nr. {id} hatte das Schreibrecht geliehen, das inzwischen bei jemand anderem liegt. Gib es zuerst zurück oder lass den Auftrag abbrechen.

## resume.not_paused
Nr. {id} ist nicht pausiert.

## resume.by_human
Du hast Nr. {id} pausiert. Nur du setzt es fort.

## resume.pausing
Das Modell ist mit Nr. {id} noch auf dem Weg zu einer sicheren Stelle. Setz es fort, sobald es ruht.

## resume.waits
Die Pause von Nr. {id} ist aufgehoben. Das Modell wartet noch auf einen Weckruf, den es bestellt hat.

## resume.done
Nr. {id} geht weiter.

## resource.bad_name
Der Name einer Ressource darf nur a–z, 0–9 und - enthalten, höchstens 32 Zeichen.

## resource.unknown
Diese Belegung gibt es nicht mehr.

## resource.taken
Du hast die Belegung Nr. {id} beendet.

## resource.expired
Die Belegung Nr. {id} von «{resource}» ist abgelaufen und gilt als verwaist.

## wake.unknown
Diesen Weckruf gibt es nicht mehr.

## wake.cancelled
Du hast den Weckruf Nr. {id} gestrichen.

## limit.reached_auto
Das Kontingent ist erschöpft. Wartende Nachrichten bleiben liegen. Konklave macht von selbst weiter, sobald es wieder verfügbar ist.

## limit.resumed
Das Kontingent ist wieder verfügbar. Es geht weiter.

## fallback.itself
{name} kann nicht für sich selbst einspringen.

## fallback.moved
Das Kontingent ist erschöpft. Nr. {id} hatte noch nicht begonnen und ging an {name}, wie du es eingestellt hast.

## fallback.back
{name} hat wieder Kontingent. Nr. {id} hatte noch nicht begonnen und ging zurück.

## decision.closed
Diese Entscheidung ist nicht mehr offen.

## decision.choose
Wähle eine Möglichkeit oder schreibe eine eigene Antwort.

## decider.helper
{name} ist ein Helfer und kann nicht entscheiden.

## browser.bad_names
Bitte nur Namen oder Adressen, mit Leerzeichen getrennt, zum Beispiel konklave.example.org.

## browser.login_half
Für eine Anmeldung braucht es Benutzername und Passwort. Lass beide Felder leer, wenn keine nötig sein soll.

## browser.login_long
Benutzername und Passwort dürfen höchstens {max} Zeichen lang sein.

## browser.unknown_name
Konklave kennt sich nicht unter dem Namen «{name}». Öffne es über die IP-Adresse und trage den Namen in den Einstellungen unter «Im Browser» ein.

## browser.no_room
Dieser Raum läuft gerade nicht. Starte ihn auf dem Computer mit Konklave.

## start.browser
Im Browser: {urls}

## start.browser_open
Achtung: Ohne Anmeldung kann jeder, der diesen Computer im Netz erreicht, Konklave bedienen und hier Befehle ausführen. Benutzername und Passwort setzt du in den Einstellungen unter «Im Browser». Mit --listen 127.0.0.1 bleibt es bei diesem Computer.

## remote.bad_address
Das ist keine IP-Adresse. 0.0.0.0 steht für alle Adressen dieses Computers.

## remote.bad_port
Der Port muss zwischen 1024 und 65535 liegen.

## remote.bad_public
Bitte nur einen Namen oder eine Adresse, bei Bedarf mit Port, zum Beispiel zuhause.example.org:7483.

## remote.off
Die Freigabe für die App ist ausgeschaltet.

## remote.not_listening
Adresse oder Port sind nicht nutzbar: {reason}

## remote.not_allowed
Das geht nur am Computer.
