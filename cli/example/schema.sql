CREATE TYPE genre AS ENUM ('novel', 'poetry', 'science');

CREATE TABLE authors (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name varchar(100) NOT NULL UNIQUE CHECK (length(name) > 0),
    password_hash text,
    website text UNIQUE,
    created_at timestamptz NOT NULL DEFAULT now()
);
COMMENT ON TABLE authors IS 'A person who writes books.';

CREATE TABLE books (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    author_id bigint NOT NULL REFERENCES authors,
    title varchar(200) NOT NULL CHECK (length(title) > 0),
    genre genre NOT NULL DEFAULT 'novel',
    stars smallint CHECK (stars BETWEEN 1 AND 5),
    price numeric(8, 2) NOT NULL CHECK (price >= 0),
    sale_price numeric(8, 2),
    published date,
    tags text[] NOT NULL DEFAULT '{}',
    details jsonb,
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (author_id, title),
    CONSTRAINT sale_below_price CHECK (sale_price < price)
);
COMMENT ON COLUMN books.stars IS 'What the readers think of it.';

CREATE TABLE loans (
    book_id uuid REFERENCES books ON DELETE CASCADE,
    reader varchar(50) CHECK (length(reader) > 0),
    due date NOT NULL,
    note varchar(100),
    PRIMARY KEY (book_id, reader)
);
CREATE INDEX ON loans (reader);
CREATE INDEX ON loans (due);

-- No primary key: the unique index finds a row.
CREATE TABLE covers (
    book_id uuid NOT NULL REFERENCES books ON DELETE CASCADE,
    side varchar(10) NOT NULL,
    image bytea NOT NULL,
    thumbnail bytea,
    note varchar(100),
    UNIQUE (book_id, side)
);
