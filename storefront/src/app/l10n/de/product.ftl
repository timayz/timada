# A product's page: its price, the options to pick, its facts, what shoppers
# said of it and what goes with it.

product_rating =
    { $count ->
        [one] { NUMBER($rating, minimumFractionDigits: 1, maximumFractionDigits: 1) }/5 · { $count } Bewertung
       *[other] { NUMBER($rating, minimumFractionDigits: 1, maximumFractionDigits: 1) }/5 · { $count } Bewertungen
    }
product_sold_out = Ausverkauft
product_not_sold_here = In Ihrem Land nicht erhältlich
product_few_left = Nur noch { $left } auf Lager
product_quantity = Menge
    .label = Menge von { $name }
product_delivery_within = Versand mit Sendungsverfolgung, Lieferzeit { $days }
product_delivery = Versand mit Sendungsverfolgung
product_money_back = 14 Tage Geld-zurück-Garantie
product_service = Ein Kundenservice, der für Sie da ist
product_see_price = Preis dieser Auswahl ansehen
product_description = Beschreibung
product_facts = Weitere Informationen
product_reviews = Kundenbewertungen
    .pages = Seiten der Bewertungen
product_reviews_none = Noch keine Bewertungen. Schon gekauft? Geben Sie Ihre Bewertung auf der Seite Ihrer Bestellung ab.
product_picture = Bild { $n } von { $count }
product_review_photo = Ein Foto des Kunden
product_review_reply = Antwort des Shops
product_reviews_newer = Neuere Bewertungen
product_reviews_page = Seite { $page } von { $pages }
product_reviews_older = Ältere Bewertungen
product_related = Ähnliche Produkte
off_sale_title = Nicht mehr im Verkauf
off_sale_text = Dieser Artikel ist nicht mehr im Verkauf. Hier sind die ähnlichsten, die es noch sind.
off_sale_none = Dieser Artikel ist nicht mehr im Verkauf, und derzeit ist nichts Ähnliches erhältlich.
sold_out_title = Nicht vorrätig
sold_out_text = Dieser Artikel ist nicht vorrätig. Hier sind die ähnlichsten, die erhältlich sind.
sold_out_none = Dieser Artikel ist nicht vorrätig, und derzeit ist nichts Ähnliches erhältlich.
off_sale_all = Den ganzen Shop ansehen
