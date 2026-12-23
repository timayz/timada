# An order's page: its status, its lines, its parcels, the shopper's reviews
# of its products and its invoice; and the mailed review link once expired.

order_title = Ordine { $reference }
order_thanks = Grazie per il tuo ordine!
order_recorded_before = Il tuo ordine
order_recorded_after = è stato registrato.
order_status_cancelling = Annullamento in corso.
order_status_authorized_supplier = Registrato: l'importo sarà addebitato sulla tua carta non appena il negozio lo avrà confermato.
order_status_authorized = Registrato: il pagamento è in corso.
order_status_paid = Pagato: il negozio lo sta preparando.
order_status_fulfilled = Spedito: è in viaggio.
order_status_refunded = Annullato, e il pagamento rimborsato.
order_status_cancelled = Annullato. Non è stato addebitato nulla.
order_cancelled_notice = Il tuo ordine è annullato: non è stato addebitato nulla.
order_cancel = Annulla il mio ordine
order_cancel_text = Finché il negozio non lo ha ordinato al suo fornitore, il tuo ordine può essere annullato qui, e non viene addebitato nulla.
order_cancel_confirm = Conferma l'annullamento
order_tracking_number = Numero del pacco:
order_parcel = Pacco { $number }
order_parcel_info_received = Comunicato al corriere
order_parcel_in_transit = In viaggio
order_parcel_out_for_delivery = In consegna
order_parcel_to_collect = Disponibile in un punto di ritiro
order_parcel_delivered = Consegnato
order_parcel_failed_attempt = Tentativo di consegna non riuscito
order_parcel_exception = Problema di consegna
order_parcel_expected = Arrivo previsto il { $date }
order_parcel_late = In ritardo
order_parcel_progress = Fase { $stage } di { $of }
tracking_title = Tracciamento dell'ordine { $reference }
tracking_expected_between = Consegna prevista tra il { $first } e il { $last }
tracking_late = La consegna è in ritardo: era prevista entro il { $date }.
tracking_not_shipped = Il tuo ordine è in preparazione: non è ancora stato spedito.
tracking_no_news = Il tuo ordine è stato spedito. Le tappe del pacco compariranno qui non appena il corriere le comunicherà.
tracking_cancelled = Questo ordine è annullato.
tracking_see_order = Vedi tutto l'ordine
order_discount_before = Codice sconto
order_discount_after = : -{ $amount }
order_shipping = Spedizione ({ $name }): { $amount }
order_shipping_free = Gratuita
order_total = Totale:
order_delivery_estimate = Consegna stimata: { $days } dall'ordine
order_shipping_address = Indirizzo di consegna
order_billing_address = Indirizzo di fatturazione
order_confirmation_sent = Una conferma viene inviata a { $email }.
order_reviews_title = Le tue recensioni
order_review_sent = Grazie! La tua recensione è stata trasmessa al negozio.
order_review_revised = Le tue modifiche sono state trasmesse al negozio.
order_review_pending = La tua recensione è in attesa di pubblicazione da parte del negozio.
order_review_published = La tua recensione è pubblicata. Grazie!
order_review_rejected = Il negozio non ha pubblicato la tua recensione.
order_review_reply = Risposta del negozio
order_review_edit = Modifica la mia recensione
order_review_rating = La tua valutazione
order_review_stars =
    { $count ->
        [one] { $count } stella
       *[other] { $count } stelle
    }
order_review_title = Titolo (facoltativo)
order_review_body = La tua recensione
order_review_kept_photos = Le tue foto
order_review_photo_alt = Una foto che hai aggiunto
order_review_keep_photo = Mantieni questa foto
order_review_add_photos = Aggiungi foto (fino a { $max } in tutto)
order_review_save = Salva le mie modifiche
order_review_photos = Foto (facoltativo, fino a { $max })
order_review_send = Invia la mia recensione
order_invoice_title = Fattura
order_invoice_pending = La tua fattura è in preparazione: comparirà qui tra un istante.
order_document_credit_note = Nota di credito { $label }
order_document_invoice = Fattura { $label }
order_review_link_expired_title = Link scaduto
order_review_link_expired_heading = Questo link è scaduto
order_review_link_expired_text = Il link per recensire il tuo ordine non funziona più. Accedi con l'indirizzo e-mail usato per ordinare per ritrovare i tuoi ordini e lasciare la tua recensione.
