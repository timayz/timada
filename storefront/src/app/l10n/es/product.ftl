# A product's page: its price, the options to pick, its facts, what shoppers
# said of it and what goes with it.

product_rating =
    { $count ->
        [one] { NUMBER($rating, minimumFractionDigits: 1, maximumFractionDigits: 1) }/5 · { $count } opinión
       *[other] { NUMBER($rating, minimumFractionDigits: 1, maximumFractionDigits: 1) }/5 · { $count } opiniones
    }
product_sold_out = Agotado
product_not_sold_here = No se vende en tu país
product_few_left = Solo quedan { $left } en stock
product_quantity = Cantidad
    .label = cantidad de { $name }
product_delivery_within = Envío con seguimiento en { $days }
product_delivery = Envío con seguimiento
product_money_back = Garantía de devolución de 14 días
product_service = Atención al cliente a tu disposición
product_see_price = Ver el precio de esta opción
product_description = Descripción
product_facts = Información adicional
product_reviews = Opiniones de clientes
    .pages = Páginas de opiniones
product_reviews_none = Todavía no hay opiniones. ¿Lo has comprado? Deja tu opinión desde la página de tu pedido.
product_picture = Imagen { $n } de { $count }
product_review_photo = Una foto del cliente
product_review_reply = Respuesta de la tienda
product_reviews_newer = Opiniones más recientes
product_reviews_page = Página { $page } de { $pages }
product_reviews_older = Opiniones más antiguas
product_related = Productos similares
off_sale_title = Ya no está a la venta
off_sale_text = Este producto ya no está a la venta. Estos son los más parecidos que aún lo están.
off_sale_none = Este producto ya no está a la venta, y ahora mismo no hay nada parecido a la venta.
sold_out_title = Agotado
sold_out_text = Este producto está agotado. Estos son los más parecidos que están disponibles.
sold_out_none = Este producto está agotado, y ahora mismo no hay nada parecido disponible.
off_sale_all = Ver toda la tienda
