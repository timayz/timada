# A product's page: its price, the options to pick, its facts, what shoppers
# said of it and what goes with it.

product_rating =
    { $count ->
        [one] { NUMBER($rating, minimumFractionDigits: 1, maximumFractionDigits: 1) }/5 · { $count } recensione
       *[other] { NUMBER($rating, minimumFractionDigits: 1, maximumFractionDigits: 1) }/5 · { $count } recensioni
    }
product_sold_out = Esaurito
product_not_sold_here = Non venduto nel tuo paese
product_few_left = Solo { $left } disponibili
product_quantity = Quantità
    .label = quantità di { $name }
product_delivery_within = Consegna tracciata in { $days }
product_delivery = Consegna tracciata
product_money_back = 14 giorni soddisfatti o rimborsati
product_service = Un'assistenza clienti che ti ascolta
product_see_price = Vedi il prezzo di questa scelta
product_description = Descrizione
product_facts = Informazioni aggiuntive
product_reviews = Recensioni dei clienti
    .pages = Pagine di recensioni
product_reviews_none = Ancora nessuna recensione. L'hai acquistato? Lascia la tua recensione dalla pagina del tuo ordine.
product_picture = Immagine { $n } di { $count }
product_review_photo = Una foto del cliente
product_review_reply = Risposta del negozio
product_reviews_newer = Recensioni più recenti
product_reviews_page = Pagina { $page } di { $pages }
product_reviews_older = Recensioni meno recenti
product_related = Prodotti simili
off_sale_title = Non più in vendita
off_sale_text = Questo prodotto non è più in vendita. Ecco i più simili che lo sono ancora.
off_sale_none = Questo prodotto non è più in vendita, e al momento non c'è nulla di simile in vendita.
sold_out_title = Esaurito
sold_out_text = Questo prodotto è esaurito. Ecco i più simili che sono disponibili.
sold_out_none = Questo prodotto è esaurito, e al momento non c'è nulla di simile disponibile.
off_sale_all = Vedi tutto il negozio
