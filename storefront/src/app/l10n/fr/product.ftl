# A product's page: its price, the options to pick, its facts, what shoppers
# said of it and what goes with it.

product_rating = { NUMBER($rating, minimumFractionDigits: 1, maximumFractionDigits: 1) }/5 · { $count } avis
product_sold_out = Épuisé
product_not_sold_here = Non vendu dans votre pays
product_few_left = Plus que { $left } en stock
product_quantity = Quantité
    .label = quantité de { $name }
product_delivery_within = Livraison avec suivi en { $days }
product_delivery = Livraison avec suivi
product_money_back = 14 jours satisfait ou remboursé
product_service = Un service client à votre écoute
product_see_price = Voir le prix de ce choix
product_description = Description
product_facts = Informations complémentaires
product_reviews = Avis de nos clients
    .pages = Pages d'avis
product_reviews_none = Aucun avis pour le moment. Vous l'avez acheté ? Donnez votre avis depuis la page de votre commande.
product_picture = Image { $n } sur { $count }
product_review_photo = Une photo du client
product_review_reply = Réponse de la boutique
product_reviews_newer = Avis plus récents
product_reviews_page = Page { $page } sur { $pages }
product_reviews_older = Avis plus anciens
product_related = Produits similaires
off_sale_title = Ce produit n'est plus en vente
off_sale_text = Ce produit n'est plus en vente. Voici les plus proches qui le sont encore.
off_sale_none = Ce produit n'est plus en vente, et rien d'approchant ne l'est pour l'instant.
sold_out_title = Ce produit est en rupture de stock
sold_out_text = Ce produit est en rupture de stock. Voici les plus proches qui sont disponibles.
sold_out_none = Ce produit est en rupture de stock, et rien d'approchant n'est disponible pour l'instant.
off_sale_all = Voir toute la boutique
