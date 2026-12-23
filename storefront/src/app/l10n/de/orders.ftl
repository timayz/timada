# An order's page: its status, its lines, its parcels, the shopper's reviews
# of its products and its invoice; and the mailed review link once expired.

order_title = Bestellung { $reference }
order_thanks = Vielen Dank für Ihre Bestellung!
order_recorded_before = Ihre Bestellung
order_recorded_after = ist eingegangen.
order_status_cancelling = Stornierung läuft.
order_status_authorized_supplier = Eingegangen: Ihre Karte wird belastet, sobald der Shop die Bestellung bestätigt hat.
order_status_authorized = Eingegangen: Die Zahlung wird verarbeitet.
order_status_paid = Bezahlt: Der Shop bereitet sie vor.
order_status_fulfilled = Versendet: Sie ist unterwegs.
order_status_refunded = Storniert, und die Zahlung wurde erstattet.
order_status_cancelled = Storniert. Es wurde nichts abgebucht.
order_cancelled_notice = Ihre Bestellung ist storniert: Es wurde nichts abgebucht.
order_cancel = Meine Bestellung stornieren
order_cancel_text = Solange der Shop sie noch nicht bei seinem Lieferanten bestellt hat, können Sie Ihre Bestellung hier stornieren, und es wird nichts abgebucht.
order_cancel_confirm = Stornierung bestätigen
order_tracking_number = Paketnummer:
order_parcel = Paket { $number }
order_parcel_info_received = Beim Paketdienst angekündigt
order_parcel_in_transit = Unterwegs
order_parcel_out_for_delivery = In Zustellung
order_parcel_to_collect = Abholbereit in einer Abholstelle
order_parcel_delivered = Zugestellt
order_parcel_failed_attempt = Zustellversuch ohne Erfolg
order_parcel_exception = Problem bei der Lieferung
order_parcel_expected = Voraussichtlich am { $date }
order_parcel_late = Verspätet
order_parcel_progress = Schritt { $stage } von { $of }
tracking_title = Sendungsverfolgung der Bestellung { $reference }
tracking_expected_between = Lieferung voraussichtlich zwischen dem { $first } und dem { $last }
tracking_late = Die Lieferung verspätet sich: Sie war bis spätestens { $date } vorgesehen.
tracking_not_shipped = Ihre Bestellung wird vorbereitet: Sie ist noch nicht versendet.
tracking_no_news = Ihre Bestellung ist versendet. Die Stationen des Pakets erscheinen hier, sobald der Paketdienst sie meldet.
tracking_cancelled = Diese Bestellung ist storniert.
tracking_see_order = Ganze Bestellung ansehen
order_discount_before = Rabattcode
order_discount_after = : -{ $amount }
order_shipping = Versand ({ $name }): { $amount }
order_shipping_free = Kostenlos
order_total = Gesamt:
order_delivery_estimate = Voraussichtliche Lieferung: { $days } nach der Bestellung
order_shipping_address = Lieferadresse
order_billing_address = Rechnungsadresse
order_confirmation_sent = Eine Bestätigung wird an { $email } gesendet.
order_reviews_title = Ihre Bewertungen
order_review_sent = Vielen Dank! Ihre Bewertung wurde an den Shop weitergeleitet.
order_review_revised = Ihre Änderungen wurden an den Shop weitergeleitet.
order_review_pending = Ihre Bewertung wartet auf die Veröffentlichung durch den Shop.
order_review_published = Ihre Bewertung ist veröffentlicht. Vielen Dank!
order_review_rejected = Der Shop hat Ihre Bewertung nicht veröffentlicht.
order_review_reply = Antwort des Shops
order_review_edit = Meine Bewertung bearbeiten
order_review_rating = Ihre Sternebewertung
order_review_stars =
    { $count ->
        [one] { $count } Stern
       *[other] { $count } Sterne
    }
order_review_title = Titel (optional)
order_review_body = Ihre Bewertung
order_review_kept_photos = Ihre Fotos
order_review_photo_alt = Ein Foto, das Sie hinzugefügt haben
order_review_keep_photo = Dieses Foto behalten
order_review_add_photos = Fotos hinzufügen (insgesamt bis zu { $max })
order_review_save = Änderungen speichern
order_review_photos = Fotos (optional, bis zu { $max })
order_review_send = Bewertung senden
order_invoice_title = Rechnung
order_invoice_pending = Ihre Rechnung wird erstellt: Sie erscheint gleich hier.
order_document_credit_note = Gutschrift { $label }
order_document_invoice = Rechnung { $label }
order_review_link_expired_title = Link abgelaufen
order_review_link_expired_heading = Dieser Link ist abgelaufen
order_review_link_expired_text = Der Link zum Bewerten Ihrer Bestellung funktioniert nicht mehr. Melden Sie sich mit der E-Mail-Adresse an, mit der Sie bestellt haben, um Ihre Bestellungen zu finden und Ihre Bewertung abzugeben.
