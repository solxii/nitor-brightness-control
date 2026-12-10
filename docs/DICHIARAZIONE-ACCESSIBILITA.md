# Dichiarazione di accessibilità: Nitor

## Ambito

Questa dichiarazione riguarda Nitor e Nitor Plus versione 0.6.0 su Windows 10 (1809 e successivi) e Windows 11, x64 e ARM64, e il suo sito web <https://solxii.github.io/nitor-brightness-control/>.

## Ispirato a

Vogliamo che Nitor sia accessibile a tutti. Si ispira alle [linee guida di accessibilità SOLXII](https://solxii.github.io/principles), che riprendono il livello AA delle WCAG 2.2 e, per il software desktop, le parti pertinenti della norma EN 301 549 v3.2.1 (tecnologie assistive, preferenze dell'utente, documentazione).

## A che punto siamo

Vicini, ma non ancora del tutto. Le lacune sotto sono note e pianificate; la principale è che l'app è stata verificata con la revisione del codice e con controlli automatici, non ancora con screen reader su dispositivi reali.

## Cosa funziona

- **Tastiera:** ogni azione si può fare senza mouse. Icone e menu nell'area di notifica: Win+B, frecce, Invio, tasto menu. Pannello, Impostazioni e selettore della mappa: Tab e Maiusc+Tab, frecce per cursori e scelte (Pag su/giù e Home/Fine per passi più grandi), Spazio o Invio per attivare, Esc per chiudere. Il popup di supporto: Tab e Maiusc+Tab tra i suoi tre controlli, Invio o Spazio per attivare, Esc per "Non ora". Il controllo con il focus ha un anello visibile di 2 px.
- **Screen reader e controllo vocale:** il pannello, le Impostazioni, il selettore della mappa e il popup di supporto espongono ogni controllo tramite UI Automation con nome, ruolo e stato o valore. I nomi iniziano con l'etichetta visibile, così i comandi vocali corrispondono a ciò che si vede. I cursori dicono il valore con l'unità. Le modifiche non causate dall'utente (un aggiornamento disponibile, il promemoria di supporto) sono annunciate con garbo. Il popup di supporto si apre senza prendere il focus, tranne quando è in esecuzione uno screen reader: allora si apre con il focus.
- **Contrasto elevato e colori:** con il tema a contrasto elevato di Windows l'interfaccia e le icone usano i colori di sistema. Nessuna informazione è data solo dal colore. Il bordo del pulsante "Non ora" ha un contrasto di almeno 3:1.
- **Dimensione del testo e scala:** il pannello, le Impostazioni e il popup di supporto seguono la scala dello schermo e l'impostazione Dimensione testo di Windows (fino al 225%). Il testo va a capo; niente è tagliato.
- **Movimento e tempi:** le animazioni seguono l'impostazione "Mostra animazioni" di Windows. L'unico timer è quello del popup di supporto, che si chiude dopo un minuto; si ferma finché ha il focus o il puntatore è sopra, e tutto ciò che contiene è anche nelle Impostazioni.
- **Lingua:** inglese e italiano, secondo la lingua di Windows. Nomi accessibili e messaggi di errore sono tradotti, e gli errori dicono cosa è successo e cosa fare.
- **Riga di comando:** ogni azione sulla luminosità è disponibile anche dalla riga di comando.
- **Sito web:** link per saltare al contenuto, titoli in ordine, intestazioni di tabella corrette, utilizzabile a 320 px di larghezza e zoom 400%, nessuna richiesta a terzi.

## Lacune note e piano

| Lacuna | Chi riguarda | Alternativa | Piano |
|--------|--------------|-------------|-------|
| Non ancora provato con Narrator, NVDA o Voice Access su dispositivi reali, né con Accessibility Insights | Utenti di screen reader e controllo vocale | Nessuna necessaria se funziona; segnalate i problemi | Provare prima della prossima versione e correggere quanto emerge |
| Il selettore dei colori non ha una finestra per colori personalizzati | Chi vuole un colore esatto | Scrivere un valore esadecimale (`#RRGGBB`) nel campo | Nessun piano per aggiungerla |
| Solo inglese e italiano | Chi usa altre lingue | Nessuna | Aggiungere lingue quando qualcuno le traduce |
| La riga di comando scrive solo in inglese | Chi la usa in un'altra lingua | L'interfaccia è tradotta | Tradurla insieme all'interfaccia |
| Il pulsante Ko-fi apre una pagina web fuori da Nitor | Chiunque | Tutto il resto funziona senza | Nessuno; è facoltativo |

## Come abbiamo verificato

- **Data:** 2026-12-08, versione 0.6.0
- **Metodo:** revisione del codice rispetto alle linee guida; controlli automatici (test unitari dei calcoli di contrasto, analisi del codice e del markup del sito).
- **Ancora mancanti:** prove manuali con Narrator, NVDA, Voice Access, i temi a contrasto elevato di Windows, scala dello schermo al 200% e dimensione del testo al 200%, e Accessibility Insights per Windows, su dispositivi reali.

## Feedback

Qualcosa non funziona per voi? Aprite una segnalazione su <https://github.com/solxii/nitor-brightness-control/issues> oppure scrivete a solxii.mission@proton.me. Rispondiamo entro 7 giorni e seguiamo ogni segnalazione fino a quando è risolta o spiegata.

*Ultimo aggiornamento: 2026-12-08*
