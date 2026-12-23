# A product's page: its price, the options to pick, its facts, what shoppers
# said of it and what goes with it.

product_rating =
    { $count ->
        [one] { NUMBER($rating, minimumFractionDigits: 1, maximumFractionDigits: 1) }/5 · { $count } review
       *[other] { NUMBER($rating, minimumFractionDigits: 1, maximumFractionDigits: 1) }/5 · { $count } reviews
    }
product_sold_out = Uitverkocht
product_few_left = Nog maar { $left } op voorraad
product_quantity = Aantal
    .label = aantal van { $name }
product_delivery_within = Bezorging met track & trace binnen { $days }
product_delivery = Bezorging met track & trace
product_money_back = 14 dagen niet goed, geld terug
product_service = Een klantenservice die voor je klaarstaat
product_see_price = Bekijk de prijs van deze keuze
product_description = Beschrijving
product_facts = Aanvullende informatie
product_reviews = Reviews van klanten
    .pages = Pagina's met reviews
product_reviews_none = Nog geen reviews. Heb je het gekocht? Schrijf je review vanaf de pagina van je bestelling.
product_picture = Afbeelding { $n } van { $count }
product_review_photo = Een foto van de klant
product_review_reply = Reactie van de winkel
product_reviews_newer = Nieuwere reviews
product_reviews_page = Pagina { $page } van { $pages }
product_reviews_older = Oudere reviews
product_related = Vergelijkbare producten
