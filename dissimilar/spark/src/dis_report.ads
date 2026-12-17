--  One report of an aircraft as the tracker reads it, and the counters of what the thread has
--  read and refused (SPEC DIS-2 to DIS-4, DIS-41).

with Dis_Types; use Dis_Types;

--  REQ: OA-DIS-024
--  REQ: OA-DIS-025
package Dis_Report
  with SPARK_Mode
is
   subtype I32 is I64 range -(2**31) .. 2**31 - 1;
   subtype Tenth_Deg is Natural range 0 .. 3599;

   type Report is record
      Addr       : Addr_T := 0;
      Time       : Time_Ms := 0;
      Lat        : Lat_E7 := 0;
      Lon        : Lon_E7 := 0;
      Non_Icao   : Boolean := False;
      Stale      : Boolean := False;
      Ground     : Boolean := False;
      Source     : Natural range 0 .. 255 := 255;   --  255 absent
      Alt_Known  : Boolean := False;
      Alt_Ft     : I32 := 0;                        --  barometric, feet
      Vr_Known   : Boolean := False;
      Vr_Fpm     : I32 := 0;
      Vel_Known  : Boolean := False;                --  ground speed and track both present
      Gs         : Natural range 0 .. 65_534 := 0;  --  0.1 kt
      Trk        : Tenth_Deg := 0;                  --  0.1 degree
      Nacp       : Natural range 0 .. 255 := 255;   --  255 absent
      Nic        : Natural range 0 .. 255 := 255;
      Nacv       : Natural range 0 .. 255 := 255;
      Code_Known : Boolean := False;
      Code       : Natural range 0 .. 9_999 := 0;   --  Mode 3/A, the octal digits read as decimal
   end record;

   --  DIS-3: the sources of ADS-B class, or absent.
   function Source_Ok (S : Natural) return Boolean
   is (S in 0 | 1 | 2 | 8 | 9 | 255);

   --  Everything the health line counts (FORMAT.md). Counts only grow.
   type Counters is record
      --  Reader
      Frames, Bytes_Discarded, Frames_Not_Message, Payloads_Refused, Payloads_Not_Ads,
      Records, Records_Dropped : Count_T := 0;
      --  Tracker
      Reports_In, Accepted, Refused_Non_Icao, Refused_Source, Refused_Stale,
      Refused_Out_Of_Order, Refused_Duplicate_Time, Refused_Clock_Ahead, Refused_Clock_Behind,
      Refused_Capacity, Ground_No_Track, Gate_Rejects, Reinits, Tentative_Restarts,
      Confirmations, Dropped, Tentative_Expired, Clock_Rebases : Count_T := 0;
      --  Alert
      Pairs_Opened, Pairs_Closed : Count_T := 0;
   end record;

   Cnt : Counters;

end Dis_Report;
