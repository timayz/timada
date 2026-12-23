# An order's page: its status, its lines, its parcels, the shopper's reviews
# of its products and its invoice; and the mailed review link once expired.

order_title = Bestelling { $reference }
order_thanks = Bedankt voor je bestelling!
order_recorded_before = Je bestelling
order_recorded_after = is ontvangen.
order_status_cancelling = Wordt geannuleerd.
order_status_authorized_supplier = Ontvangen: het bedrag wordt van je kaart afgeschreven zodra de winkel de bestelling heeft bevestigd.
order_status_authorized = Ontvangen: de betaling wordt verwerkt.
order_status_paid = Betaald: de winkel maakt de bestelling klaar.
order_status_fulfilled = Verzonden: de bestelling is onderweg.
order_status_refunded = Geannuleerd, en de betaling is terugbetaald.
order_status_cancelled = Geannuleerd. Er is niets afgeschreven.
order_cancelled_notice = Je bestelling is geannuleerd: er is niets afgeschreven.
order_cancel = Mijn bestelling annuleren
order_cancel_text = Zolang de winkel je bestelling nog niet bij de leverancier heeft besteld, kun je haar hier annuleren, en wordt er niets afgeschreven.
order_cancel_confirm = Annulering bevestigen
order_tracking_number = Pakketnummer:
order_parcel = Pakket { $number }
order_parcel_info_received = Aangemeld bij de vervoerder
order_parcel_in_transit = Onderweg
order_parcel_out_for_delivery = Bezorger is onderweg
order_parcel_to_collect = Ligt klaar bij een afhaalpunt
order_parcel_delivered = Bezorgd
order_parcel_failed_attempt = Bezorgpoging mislukt
order_parcel_exception = Probleem met de bezorging
order_parcel_expected = Verwacht op { $date }
order_parcel_late = Vertraagd
order_parcel_progress = Stap { $stage } van { $of }
tracking_title = Bestelling { $reference } volgen
tracking_expected_between = Bezorging verwacht tussen { $first } en { $last }
tracking_late = De bezorging is vertraagd: ze werd uiterlijk op { $date } verwacht.
tracking_not_shipped = Je bestelling wordt klaargemaakt: ze is nog niet verzonden.
tracking_no_news = Je bestelling is verzonden. De stappen van het pakket verschijnen hier zodra de vervoerder ze doorgeeft.
tracking_cancelled = Deze bestelling is geannuleerd.
tracking_see_order = Bekijk de hele bestelling
order_discount_before = Kortingscode
order_discount_after = : -{ $amount }
order_shipping = Verzending ({ $name }): { $amount }
order_shipping_free = Gratis
order_total = Totaal:
order_delivery_estimate = Verwachte bezorging: { $days } na de bestelling
order_shipping_address = Bezorgadres
order_billing_address = Factuuradres
order_confirmation_sent = Er is een bevestiging gestuurd naar { $email }.
order_reviews_title = Je reviews
order_review_sent = Bedankt! Je review is doorgestuurd naar de winkel.
order_review_revised = Je wijzigingen zijn doorgestuurd naar de winkel.
order_review_pending = Je review wacht op publicatie door de winkel.
order_review_published = Je review is gepubliceerd. Bedankt!
order_review_rejected = De winkel heeft je review niet gepubliceerd.
order_review_reply = Reactie van de winkel
order_review_edit = Mijn review wijzigen
order_review_rating = Je beoordeling
order_review_stars =
    { $count ->
        [one] { $count } ster
       *[other] { $count } sterren
    }
order_review_title = Titel (optioneel)
order_review_body = Je review
order_review_kept_photos = Je foto's
order_review_photo_alt = Een foto die je hebt toegevoegd
order_review_keep_photo = Deze foto behouden
order_review_add_photos = Foto's toevoegen (maximaal { $max } in totaal)
order_review_save = Mijn wijzigingen opslaan
order_review_photos = Foto's (optioneel, maximaal { $max })
order_review_send = Mijn review versturen
order_invoice_title = Factuur
order_invoice_pending = Je factuur wordt opgemaakt: ze verschijnt hier over een ogenblik.
order_document_credit_note = Creditnota { $label }
order_document_invoice = Factuur { $label }
order_review_link_expired_title = Link verlopen
order_review_link_expired_heading = Deze link is verlopen
order_review_link_expired_text = De link om een review over je bestelling te schrijven werkt niet meer. Log in met het e-mailadres waarmee je hebt besteld om je bestellingen terug te vinden en je review te schrijven.
