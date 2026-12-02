CREATE SCHEMA fk_label_fixture;
CREATE TABLE fk_label_fixture.parent (
    tenant integer NOT NULL,
    id integer NOT NULL,
    name text NOT NULL,
    PRIMARY KEY (tenant, id)
);
CREATE TABLE fk_label_fixture.child (
    tenant integer NOT NULL,
    parent_id integer NOT NULL,
    PRIMARY KEY (tenant, parent_id),
    FOREIGN KEY (tenant, parent_id) REFERENCES fk_label_fixture.parent (tenant, id)
);
INSERT INTO fk_label_fixture.parent VALUES (1, 12, 'Ada'), (2, 12, 'Grace');
INSERT INTO fk_label_fixture.child VALUES (1, 12), (2, 12);
