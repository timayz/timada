# A product's page: its price, the options to pick, its facts, what shoppers
# said of it and what goes with it.

product_rating =
    { $count ->
        [one] { NUMBER($rating, minimumFractionDigits: 1, maximumFractionDigits: 1) }/5 · { $count } review
       *[other] { NUMBER($rating, minimumFractionDigits: 1, maximumFractionDigits: 1) }/5 · { $count } reviews
    }
product_sold_out = Uitverkocht
product_not_sold_here = Niet te koop in je land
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
off_sale_title = Niet meer te koop
off_sale_text = Dit product is niet meer te koop. Dit zijn de meest vergelijkbare die dat nog wel zijn.
off_sale_none = Dit product is niet meer te koop, en op dit moment is er niets vergelijkbaars te koop.
sold_out_title = Niet op voorraad
sold_out_text = Dit product is niet op voorraad. Dit zijn de meest vergelijkbare die wel leverbaar zijn.
sold_out_none = Dit product is niet op voorraad, en op dit moment is er niets vergelijkbaars leverbaar.
off_sale_all = De hele winkel bekijken
