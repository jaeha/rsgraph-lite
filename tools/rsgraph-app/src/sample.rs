//! A small movie graph for trying the app out.

pub const MOVIES: &str = "
CREATE
  (matrix:Movie {title: 'The Matrix', released: 1999, tagline: 'Welcome to the Real World'}),
  (reloaded:Movie {title: 'The Matrix Reloaded', released: 2003}),
  (wick:Movie {title: 'John Wick', released: 2014}),
  (speed:Movie {title: 'Speed', released: 1994}),
  (cloud:Movie {title: 'Cloud Atlas', released: 2012}),
  (devil:Movie {title: 'The Devil\\'s Advocate', released: 1997}),
  (sleepless:Movie {title: 'Sleepless in Seattle', released: 1993}),
  (mail:Movie {title: 'You\\'ve Got Mail', released: 1998}),
  (keanu:Person {name: 'Keanu Reeves', born: 1964}),
  (carrie:Person {name: 'Carrie-Anne Moss', born: 1967}),
  (laurence:Person {name: 'Laurence Fishburne', born: 1961}),
  (hugo:Person {name: 'Hugo Weaving', born: 1960}),
  (lana:Person:Director {name: 'Lana Wachowski', born: 1965}),
  (lilly:Person:Director {name: 'Lilly Wachowski', born: 1967}),
  (chad:Person:Director {name: 'Chad Stahelski', born: 1968}),
  (sandra:Person {name: 'Sandra Bullock', born: 1964}),
  (tom:Person {name: 'Tom Hanks', born: 1956}),
  (halle:Person {name: 'Halle Berry', born: 1966}),
  (charlize:Person {name: 'Charlize Theron', born: 1975}),
  (al:Person {name: 'Al Pacino', born: 1940}),
  (meg:Person {name: 'Meg Ryan', born: 1961}),
  (nora:Person:Director {name: 'Nora Ephron', born: 1941}),
  (keanu)-[:ACTED_IN {roles: ['Neo']}]->(matrix),
  (keanu)-[:ACTED_IN {roles: ['Neo']}]->(reloaded),
  (keanu)-[:ACTED_IN {roles: ['John Wick']}]->(wick),
  (keanu)-[:ACTED_IN {roles: ['Jack Traven']}]->(speed),
  (keanu)-[:ACTED_IN {roles: ['Kevin Lomax']}]->(devil),
  (carrie)-[:ACTED_IN {roles: ['Trinity']}]->(matrix),
  (carrie)-[:ACTED_IN {roles: ['Trinity']}]->(reloaded),
  (laurence)-[:ACTED_IN {roles: ['Morpheus']}]->(matrix),
  (laurence)-[:ACTED_IN {roles: ['Morpheus']}]->(reloaded),
  (hugo)-[:ACTED_IN {roles: ['Agent Smith']}]->(matrix),
  (hugo)-[:ACTED_IN {roles: ['Agent Smith']}]->(reloaded),
  (hugo)-[:ACTED_IN {roles: ['Bill Smoke']}]->(cloud),
  (tom)-[:ACTED_IN {roles: ['Zachry']}]->(cloud),
  (halle)-[:ACTED_IN {roles: ['Luisa Rey']}]->(cloud),
  (sandra)-[:ACTED_IN {roles: ['Annie Porter']}]->(speed),
  (charlize)-[:ACTED_IN {roles: ['Mary Ann Lomax']}]->(devil),
  (al)-[:ACTED_IN {roles: ['John Milton']}]->(devil),
  (tom)-[:ACTED_IN {roles: ['Sam Baldwin']}]->(sleepless),
  (meg)-[:ACTED_IN {roles: ['Annie Reed']}]->(sleepless),
  (tom)-[:ACTED_IN {roles: ['Joe Fox']}]->(mail),
  (meg)-[:ACTED_IN {roles: ['Kathleen Kelly']}]->(mail),
  (lana)-[:DIRECTED]->(matrix), (lilly)-[:DIRECTED]->(matrix),
  (lana)-[:DIRECTED]->(reloaded), (lilly)-[:DIRECTED]->(reloaded),
  (lana)-[:DIRECTED]->(cloud), (lilly)-[:DIRECTED]->(cloud),
  (chad)-[:DIRECTED]->(wick),
  (nora)-[:DIRECTED]->(sleepless), (nora)-[:DIRECTED]->(mail),
  (keanu)-[:KNOWS {since: 1998}]->(carrie),
  (keanu)-[:KNOWS]->(laurence),
  (carrie)-[:KNOWS]->(laurence),
  (keanu)-[:KNOWS]->(sandra),
  (tom)-[:KNOWS]->(meg),
  (lana)-[:KNOWS]->(lilly)
";

pub const SETUP: &[&str] = &[
    "CREATE CONSTRAINT movie_title FOR (m:Movie) REQUIRE m.title IS UNIQUE",
    "CREATE INDEX person_name FOR (p:Person) ON (p.name)",
];

pub fn load(db: &rsgraph::Database) -> rsgraph::Result<()> {
    for q in SETUP {
        db.execute(q)?;
    }
    db.execute(MOVIES)?;
    Ok(())
}
