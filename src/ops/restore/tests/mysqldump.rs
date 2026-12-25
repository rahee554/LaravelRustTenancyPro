//! A dump shaped like real `mysqldump --single-transaction --routines --triggers --events` output
//! for one database must still pass with `--allow-routines`, and the same dump without the routine
//! section (what `tenant:backup` writes by default) must pass without it, so the deny-by-default
//! scan does not break real backups.

use super::*;

pub(super) const REAL_DUMP: &str = r#"-- MySQL dump 10.13  Distrib 8.0.36, for Linux (x86_64)
--
-- Host: db.internal    Database: tenant_a
-- ------------------------------------------------------
-- Server version	8.0.36

/*!40101 SET @OLD_CHARACTER_SET_CLIENT=@@CHARACTER_SET_CLIENT */;
/*!40101 SET @OLD_CHARACTER_SET_RESULTS=@@CHARACTER_SET_RESULTS */;
/*!40101 SET @OLD_COLLATION_CONNECTION=@@COLLATION_CONNECTION */;
/*!50503 SET NAMES utf8mb4 */;
/*!40103 SET @OLD_TIME_ZONE=@@TIME_ZONE */;
/*!40103 SET TIME_ZONE='+00:00' */;
/*!40014 SET @OLD_UNIQUE_CHECKS=@@UNIQUE_CHECKS, UNIQUE_CHECKS=0 */;
/*!40014 SET @OLD_FOREIGN_KEY_CHECKS=@@FOREIGN_KEY_CHECKS, FOREIGN_KEY_CHECKS=0 */;
/*!40101 SET @OLD_SQL_MODE=@@SQL_MODE, SQL_MODE='NO_AUTO_VALUE_ON_ZERO' */;
/*!40111 SET @OLD_SQL_NOTES=@@SQL_NOTES, SQL_NOTES=0 */;

--
-- Current Database: `tenant_a`
--

CREATE DATABASE /*!32312 IF NOT EXISTS*/ `tenant_a` /*!40100 DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_0900_ai_ci */ /*!80016 DEFAULT ENCRYPTION='N' */;

USE `tenant_a`;

--
-- Table structure for table `t`
--

DROP TABLE IF EXISTS `t`;
/*!40101 SET @saved_cs_client     = @@character_set_client */;
/*!50503 SET character_set_client = utf8mb4 */;
CREATE TABLE `t` (
  `id` int NOT NULL AUTO_INCREMENT,
  `name` varchar(255) COLLATE utf8mb4_unicode_ci DEFAULT NULL,
  `price` decimal(10,2) DEFAULT '0.00',
  PRIMARY KEY (`id`),
  KEY `idx_name` (`name`)
) ENGINE=InnoDB AUTO_INCREMENT=5 DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
/*!40101 SET character_set_client = @saved_cs_client */;

LOCK TABLES `t` WRITE;
/*!40000 ALTER TABLE `t` DISABLE KEYS */;
INSERT INTO `t` VALUES (1,'it\'s; -- not a comment',1.50),(2,NULL,-3.25),(3,_binary 'ab\0cd',0x4142),(4,_utf8mb4'x',1e5);
/*!40000 ALTER TABLE `t` ENABLE KEYS */;
UNLOCK TABLES;

/*!50003 SET @saved_cs_client      = @@character_set_client */ ;
/*!50003 SET @saved_cs_results     = @@character_set_results */ ;
/*!50003 SET @saved_col_connection = @@collation_connection */ ;
/*!50003 SET character_set_client  = utf8mb4 */ ;
/*!50003 SET character_set_results = utf8mb4 */ ;
/*!50003 SET collation_connection  = utf8mb4_0900_ai_ci */ ;
/*!50003 SET @saved_sql_mode       = @@sql_mode */ ;
/*!50003 SET sql_mode              = 'ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,NO_ZERO_IN_DATE,NO_ZERO_DATE,ERROR_FOR_DIVISION_BY_ZERO,NO_ENGINE_SUBSTITUTION' */ ;
DELIMITER ;;
/*!50003 CREATE*/ /*!50017 DEFINER=`root`@`localhost`*/ /*!50003 TRIGGER `t_bi` BEFORE INSERT ON `t` FOR EACH ROW BEGIN SET NEW.name = TRIM(NEW.name); END */;;
DELIMITER ;
/*!50003 SET sql_mode              = @saved_sql_mode */ ;
/*!50003 SET character_set_client  = @saved_cs_client */ ;
/*!50003 SET character_set_results = @saved_cs_results */ ;
/*!50003 SET collation_connection  = @saved_col_connection */ ;

/*!50003 DROP PROCEDURE IF EXISTS `p` */;
DELIMITER ;;
CREATE DEFINER=`root`@`localhost` PROCEDURE `p`(IN x INT) BEGIN SELECT x; SELECT 2; END ;;
DELIMITER ;
/*!50106 SET @save_time_zone= @@TIME_ZONE */ ;
DELIMITER ;;
/*!50106 CREATE*/ /*!50117 DEFINER=`root`@`localhost`*/ /*!50106 EVENT `e` ON SCHEDULE EVERY 1 DAY DO BEGIN DELETE FROM t WHERE id < 0; END */ ;;
DELIMITER ;
/*!50106 SET TIME_ZONE= @save_time_zone */ ;
/*!40103 SET TIME_ZONE=@OLD_TIME_ZONE */;

/*!40101 SET SQL_MODE=@OLD_SQL_MODE */;
/*!40014 SET FOREIGN_KEY_CHECKS=@OLD_FOREIGN_KEY_CHECKS */;
/*!40014 SET UNIQUE_CHECKS=@OLD_UNIQUE_CHECKS */;
/*!40101 SET CHARACTER_SET_CLIENT=@OLD_CHARACTER_SET_CLIENT */;
/*!40101 SET CHARACTER_SET_RESULTS=@OLD_CHARACTER_SET_RESULTS */;
/*!40101 SET COLLATION_CONNECTION=@OLD_COLLATION_CONNECTION */;
/*!40111 SET SQL_NOTES=@OLD_SQL_NOTES */;

-- Dump completed on 2026-12-13 10:00:00
"#;

/// What `tenant:backup` writes by default (`--skip-routines --skip-triggers --skip-events`): the
/// same dump without the trigger, procedure and event section.
pub(super) fn plain_dump() -> String {
    let start = REAL_DUMP
        .find("/*!50003 SET @saved_cs_client      =")
        .unwrap();
    let end = REAL_DUMP
        .find("/*!40103 SET TIME_ZONE=@OLD_TIME_ZONE */;")
        .unwrap();
    format!("{}{}", &REAL_DUMP[..start], &REAL_DUMP[end..])
}

#[test]
fn a_real_mysqldump_shaped_dump_for_the_tenant_passes() {
    let plain = plain_dump();
    assert!(!plain.contains("DELIMITER") && !plain.contains("TRIGGER"));
    let scan = scan_text(&plain).unwrap();
    assert_eq!(scan.names, ["tenant_a"]);
    assert!(scan.complete);
    assert!(check_dump_names("tenant_a", &scan.names, false).is_ok());
    assert!(check_dump_names("tenant_b", &scan.names, false).is_err());
    // The `--routines --triggers --events` dump passes with the opt-in, with the same names.
    let with_routines = scan_text_with(REAL_DUMP, true).unwrap();
    assert_eq!(with_routines.names, ["tenant_a"]);
    assert!(with_routines.complete);
}

/// Owner decision Q-0008 (1A): without the opt-in the dump with a trigger, a procedure and an
/// event is refused at its first routine part.
#[test]
fn the_routine_dump_is_refused_without_the_opt_in() {
    assert!(matches!(
        scan_text(REAL_DUMP),
        Err(BackupError::UnreadableDump(head::ROUTINE))
    ));
}

#[test]
fn the_same_dump_read_in_small_chunks_gives_the_same_result() {
    struct Slow<'a>(&'a [u8]);
    impl std::io::Read for Slow<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.0.len().min(buf.len()).min(7);
            buf[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }
    let scan = scan_dump_with(&mut Slow(REAL_DUMP.as_bytes()), true).unwrap();
    assert_eq!(scan, scan_text_with(REAL_DUMP, true).unwrap());
    let plain = plain_dump();
    let scan = scan_dump(&mut Slow(plain.as_bytes())).unwrap();
    assert_eq!(scan, scan_text(&plain).unwrap());
}

#[test]
fn quoting_neutral_sql_modes_are_accepted() {
    for ok in [
        "SET sql_mode = 'ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES';",
        "SET sql_mode = '';",
        "SET sql_mode = @saved_sql_mode;",
        "SET @OLD_SQL_MODE=@@SQL_MODE, SQL_MODE='NO_AUTO_VALUE_ON_ZERO';",
        "SET NAMES utf8mb4 COLLATE utf8mb4_bin;",
    ] {
        assert!(scan_text(ok).is_ok(), "{ok}");
    }
}
