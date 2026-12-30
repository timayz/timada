# A product's page: its price, the options to pick, its facts, what shoppers
# said of it and what goes with it.

product_rating =
    { $count ->
        [one] { NUMBER($rating, minimumFractionDigits: 1, maximumFractionDigits: 1) }/5 · { $count } review
       *[other] { NUMBER($rating, minimumFractionDigits: 1, maximumFractionDigits: 1) }/5 · { $count } reviews
    }
product_sold_out = Sold out
product_not_sold_here = Not sold in your country
product_few_left = Only { $left } left in stock
product_quantity = Quantity
    .label = quantity of { $name }
product_delivery_within = Tracked delivery in { $days }
product_delivery = Tracked delivery
product_money_back = 14-day money-back guarantee
product_service = Customer service here to help
product_see_price = See this choice's price
product_description = Description
product_facts = Additional information
product_reviews = Customer reviews
    .pages = Review pages
product_reviews_none = No reviews yet. Bought it? Leave your review from your order's page.
product_picture = Picture { $n } of { $count }
product_review_photo = A photo from the customer
product_review_reply = Reply from the shop
product_reviews_newer = Newer reviews
product_reviews_page = Page { $page } of { $pages }
product_reviews_older = Older reviews
product_related = Similar products
off_sale_title = No longer on sale
off_sale_text = This product is no longer on sale. Here are the nearest ones that still are.
off_sale_none = This product is no longer on sale, and nothing near it is on sale right now.
sold_out_title = Out of stock
sold_out_text = This product is out of stock. Here are the nearest ones that are available.
sold_out_none = This product is out of stock, and nothing near it is available right now.
off_sale_all = See the whole shop
